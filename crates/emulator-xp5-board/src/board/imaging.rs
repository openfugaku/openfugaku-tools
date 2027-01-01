//! Shared imaging session. Register only explicit owner-fragment windows.
use fujimod_emulator_devices::BusView;
use fujimod_emulator_devices::graph::DeviceGraph;
use fujimod_emulator_devices::graph::DeviceWindow;
use fujimod_emulator_sensor_input::statistics;
use fujimod_emulator_sensor_input::{sensor, slvs};
use fujimod_emulator_xp5_imaging::imaging::buffer;
use fujimod_emulator_xp5_imaging::imaging::focus;
use fujimod_emulator_xp5_imaging::imaging::input;
use fujimod_emulator_xp5_imaging::imaging::iris;
use fujimod_emulator_xp5_imaging::imaging::paf;
use fujimod_emulator_xp5_imaging::imaging::preview;
use fujimod_emulator_xp5_imaging::imaging::work;
use fujimod_emulator_xp5_imaging::imaging::{STATISTICS_BANK_SIZE, STATISTICS_BASE};

/// The low end of the built-in lens's focus travel in motor pulses from the home threshold
/// (`imaging_focus`, position 0). X100VI 1.31, S1 in AF-S with a scene focus distance: the
/// stock contrast scan reverses lowest at about -185 (the focus driver's absolute position,
/// which reads 256 below the motor position, goes down to -441).
const FOCUS_LOW_END: i32 = -200;
/// The focus travel in pulses from [`FOCUS_LOW_END`]. X100VI 1.31: the same AF-S scan asks for
/// one move of 3128 pulses; the travel covers it with a margin. A functional value, not a
/// decoded lens limit.
const FOCUS_TRAVEL_PULSES: i32 = 3400;

pub fn register_all(
    bus: &mut DeviceGraph,
    windows: &[DeviceWindow],
    pins: &fujimod_emulator_devices::xp5::pins::SharedPins,
    film_lut: Option<fujimod_emulator_xp5_imaging::imaging::colour::FilmLutMemory>,
    calibration: crate::CardRawCalibration,
) -> Result<(), String> {
    for w in windows.iter().filter(|w| {
        matches!(
            w.kind.as_str(),
            "imaging-serial-sink" | "focus-actuator" | "iris-actuator"
        )
    }) {
        if !(0xff913000..0xff918000).contains(&w.base) || w.base & 0xfff != 0 || w.size != 0x1000 {
            return Err("invalid virtual AF/hot-shoe-flash serial window".into());
        }
        let sink = fujimod_emulator_xp5_imaging::serial_sink::Sink::new(w.base);
        let sink = if w.base == 0xff914000 {
            sink.with_finder(pins.clone())
        } else {
            sink
        };
        if !w.options.is_empty() {
            return Err("serial actuator takes no options".into());
        }
        if w.kind == "focus-actuator" {
            if w.base != 0xff914000 {
                return Err("invalid focus actuator base".into());
            }
            let actuator = focus::Focus::new(sink, pins.clone());
            // Virtual focus (fujimod_emulator_imaging::focus): the image models read the
            // built-in lens's focus motor, so contrast statistics change as the stock AF moves
            // it. Lens units are motor pulses from FOCUS_LOW_END; the travel is
            // FOCUS_TRAVEL_PULSES (see the constants).
            let motor = actuator.position();
            fujimod_emulator_imaging::focus::attach_lens(
                move |_| {
                    let pulses = motor.load(std::sync::atomic::Ordering::Relaxed);
                    (pulses - FOCUS_LOW_END).clamp(0, FOCUS_TRAVEL_PULSES) as u16
                },
                0,
                FOCUS_TRAVEL_PULSES as u16,
                None,
            );
            bus.register(w.base, w.size, Box::new(actuator))?;
        } else if w.kind == "iris-actuator" {
            if w.base != 0xff915000 {
                return Err("invalid iris actuator base".into());
            }
            bus.register(w.base, w.size, Box::new(iris::Iris::new(sink)))?;
        } else {
            bus.register(w.base, w.size, Box::new(sink))?;
        }
    }
    let sensor_window = match windows
        .iter()
        .filter(|w| w.kind == "imaging-sensor")
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => None,
        [window] => Some(*window),
        _ => return Err("more than one imaging-sensor window".into()),
    };
    // The sensor chip's gates and timed readouts are the body's image-sensor part, which the
    // catalog puts on the imaging-sensor window (`read_gate`, `standby_gate` and
    // `generator_timing_*`). An option left out is a gate the chip does not have, or readouts
    // whose frames keep the stand-in periods of the receiver and preview windows.
    let gates = match sensor_window {
        Some(w) => sensor::Gates {
            read: sensor_gate(&w.options, "read_gate")?,
            standby: sensor_gate(&w.options, "standby_gate")?,
        },
        None => sensor::Gates::default(),
    };
    let sensor = sensor::Sensor::new(
        Some(sensor::ImageRoutes {
            dma: Some([162, 163]),
            timing: [166, 164],
            // +0x18 of each RAW DMA unit is its pitch: still capture programs 0x3d80 for 7776
            // 16-bit samples, movie live view 11664 for 7776 packed 12-bit samples.
            line_stride: true,
            // INTID 165: VD callback service id 2 (0x1530748, logical 0x77). Its X-T5 4.31
            // users include the display module callback 0x2ffafa8, which arms the movie
            // V_TIMING one-shot (0x3003c88 -> 0x15332b0(0x33)) once per frame.
            frame_start_pulse: Some(165),
        }),
        gates,
    )
    // INTID 168: the interrupt of timer unit 0x27 (logical 0x81 in the descriptor table at
    // 0x190a360), which X-S20 3.30 registers (0x303f778, callback 0x303f758) before it sets the
    // sensor unit run word +0x404 on the REC exit. Its raise condition is INFERRED, see
    // `Sensor::with_unit_done_interrupt`.
    .with_unit_done_interrupt(168);
    // Frame timing of the decoded sensor readouts (sensor::GeneratorTiming).
    let sensor = match sensor_window {
        Some(w) => {
            let has_generator_timing = w.options.contains_key("generator_timing_readouts")
                || w.options.contains_key("generator_timing_shutter")
                || w.options.contains_key("generator_timing_clock_hz");
            let number = |key: &str, max: u64| {
                w.options
                    .get(key)
                    .and_then(toml::Value::as_integer)
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(|| {
                        format!("imaging-sensor {key} must be a positive bounded integer")
                    })
            };
            if has_generator_timing {
                let readouts = w
                    .options
                    .get("generator_timing_readouts")
                    .cloned()
                    .and_then(|v| v.try_into().ok())
                    .ok_or("imaging-sensor generator_timing_readouts must be a list of bytes")?;
                sensor.with_generator_timing(sensor::GeneratorTiming {
                    readouts,
                    shutter: Some(number("generator_timing_shutter", 0xffff)? as u16),
                    clock_hz: number("generator_timing_clock_hz", 1_000_000_000)?,
                    ticks_per_second: 1_000_000_000,
                    // X-T5 4.32 programs 65500 lines (table 0x36d9fb8) in the live view modes
                    // whose generator takes an outer synchronization (bit 12 of their entry in
                    // table 0x36dcde0; 0x303c150 writes it to +0x18c), and in no other live view
                    // mode. What gives it is not modelled: those frames keep the stand-in.
                    display_synced_lines: Some(65_500),
                    front: w
                        .options
                        .contains_key("generator_timing_front")
                        .then(|| number("generator_timing_front", 0xffff).map(|n| n as u16))
                        .transpose()?,
                })
            } else {
                sensor
            }
        }
        None => sensor,
    };
    // XT5_STILL_PATH=real: the modelled still data path (sensor RAW -> RIFP -> RESZ), see
    // fujimod_emulator_xp5_imaging::imaging::still. A host input.
    let still_path = fujimod_emulator_imaging::frame::still_path_real();
    let sensor = if still_path {
        sensor.with_still_channel(sensor::StillChannel {
            channel: 1,
            sixteen_bit_codes: still_raw16_codes()?,
            scene: fujimod_emulator_imaging::frame::still_scene,
            optical_black: match sensor_window {
                Some(w) => still_optical_black(&w.options)?,
                None => STILL_OPTICAL_BLACK,
            },
            cfa: sensor::Cfa::XTrans,
        })
    } else {
        sensor
    };
    // A RESZ block that takes the RIFP RAW movie stream as an inline source (its catalog
    // `inline_source` fact) completes the RAW movie path: the sensor's two interleaved packed
    // RAW12 DMA lanes carry the host scene, RIFP develops the frame they complete, and RESZ
    // scales it into the two-plane picture the preview and the HDMI output scan out.
    let inline_source = |w: &DeviceWindow| -> Result<bool, String> {
        w.options
            .get("inline_source")
            .map(|value| {
                value
                    .as_bool()
                    .ok_or_else(|| "inline_source must be a boolean".to_owned())
            })
            .transpose()
            .map(|value| value.unwrap_or(false))
    };
    let mut raw_movie = false;
    for w in windows.iter().filter(|w| w.kind == "imaging-resz") {
        raw_movie |= inline_source(w)?;
    }
    let sensor = if raw_movie {
        sensor.with_interleaved_raw12(fujimod_emulator_imaging::frame::still_scene)
    } else {
        sensor
    };
    let yc_output = fujimod_emulator_xp5_imaging::imaging::still::YcOutput::default();
    // XT5_MOVIE_PATH=real: the modelled movie data path (MOVDC -> RIFP inline -> RESZ -> TNR,
    // or sensor RAW -> RIFP -> RESZ), see fujimod_emulator_xp5_imaging::imaging::movie.
    let movie_path = fujimod_emulator_imaging::frame::movie_path_real();
    let ticks = |options: &toml::Table, key: &str| -> Result<u64, String> {
        options
            .get(key)
            .and_then(toml::Value::as_integer)
            .and_then(|n| u64::try_from(n).ok())
            .filter(|n| *n > 0)
            .and_then(|n| n.checked_mul(1000))
            .ok_or_else(|| format!("imaging requires bounded positive {key}"))
    };
    for window in windows.iter().filter(|w| w.kind == "imaging-sensor") {
        if window.base != 0xff948000 || window.size != 0x1000 {
            return Err("invalid imaging sensor window".into());
        }
        let mut command = sensor::Command::new(
            window.base,
            sensor.clone(),
            ticks(&window.options, "command_latency_us")?,
        )?;
        let single_read = "single_read_descriptor";
        if let Some(value) = window.options.get(single_read)
            && value
                .as_bool()
                .ok_or_else(|| format!("imaging-sensor {single_read} must be a boolean"))?
        {
            command = command.with_single_read_descriptor();
        }
        // Bring-up option: unmodeled words of the window keep their last write.
        if window
            .options
            .get("retain_words")
            .and_then(toml::Value::as_bool)
            == Some(true)
        {
            command = command.with_retained_window();
        }
        bus.register(window.base, window.size, Box::new(command))?;
    }
    for window in windows
        .iter()
        .filter(|w| matches!(w.kind.as_str(), "imaging-receiver" | "imaging-phy"))
    {
        if window.size != 0x1000 {
            return Err("invalid receiver/PHY window size".into());
        }
        match window.kind.as_str() {
            "imaging-receiver" => {
                if !windows.iter().any(|w| w.kind == "imaging-sensor") {
                    return Err("receiver requires sensor session".into());
                }
                let (normal_irqs, error_irqs, output_channels, timing_output) = match window.base {
                    0xff940000 => (vec![154, 156], vec![155, 157], vec![0, 1], true),
                    0xff941000 => (vec![158], vec![159], vec![1], false),
                    _ => return Err("invalid SLVS-EC receiver base".into()),
                };
                let period = ticks(&window.options, "frame_period_us")?;
                let active = if window.options.contains_key("frame_active_us") {
                    ticks(&window.options, "frame_active_us")?
                } else {
                    10_000_000
                }
                .min(period / 2)
                .max(1);
                bus.register(
                    window.base,
                    window.size,
                    Box::new(slvs::Receiver::new(
                        sensor.clone(),
                        slvs::Wiring {
                            base: window.base,
                            normal_irqs,
                            error_irqs,
                            output_channels,
                            timing_output,
                            // X-S20 3.30: switching to the viewfinder with no eye at it puts the
                            // sensor in standby (register 0 bit 0) and stops the links, but leaves
                            // the timing generator running (+0x184 bit 0, written by 0x01357fe0)
                            // and the frame timing enabled (+0x140 = 7). Live view then waits for
                            // the frame-start callback 0x0307b2e0 and never starts without it.
                            timing_without_link: true,
                            control: slvs::Control {
                                run_mask: 0x11,
                                run_value: 0x11,
                                reset_pulse: 0,
                                reset_ticks: 0,
                            },
                        },
                        period,
                        active,
                    )?),
                )?;
            }
            _ => {
                if window.base != 0xff944000 {
                    return Err("invalid SLVS-EC PHY base".into());
                }
                bus.register(window.base, window.size, Box::new(input::Phy::default()))?;
            }
        }
    }
    let io = preview::Io::default();
    // A statistics window marked `ram` (the catalog marks one that lies in the run's declared
    // RAM, such as boot SRAM) registers no device: the banks are guest memory, the imaging DMA
    // writes them through the bus, and the guest reads them back from RAM. Without any
    // statistics window the banks are guest memory too.
    let mut in_memory = true;
    for w in windows.iter().filter(|w| w.kind == "imaging-statistics") {
        if w.base != STATISTICS_BASE || w.size != (STATISTICS_BANK_SIZE * 2) as u64 {
            return Err("invalid statistics SRAM window".into());
        }
        match w.options.get("ram") {
            None => in_memory = false,
            Some(toml::Value::Boolean(ram)) => in_memory &= *ram,
            Some(_) => return Err("imaging-statistics ram must be a boolean".into()),
        }
    }
    let statistics = if in_memory {
        statistics::Statistics::in_memory(STATISTICS_BASE, STATISTICS_BANK_SIZE)?
    } else {
        statistics::Statistics::new(STATISTICS_BASE, STATISTICS_BANK_SIZE)?
    };
    // AE/AWB statistics measure the host scene at the sensor's programmed exposure.
    let statistics = statistics.with_sensor_scene(sensor.exposure());
    if !in_memory {
        for w in windows.iter().filter(|w| w.kind == "imaging-statistics") {
            bus.register(w.base, w.size, Box::new(statistics.clone()))?;
        }
    }
    for w in windows.iter().filter(|w| {
        matches!(
            w.kind.as_str(),
            "imaging-rifp" | "imaging-rifp-io" | "imaging-preview"
        )
    }) {
        let expected = match w.kind.as_str() {
            "imaging-rifp" => 0xffd02000,
            "imaging-rifp-io" => 0xffd01000,
            _ => 0xff974000,
        };
        // The RIFP window may also hold the pages of its sub-blocks (0xffd03000..0xffd0bfff).
        let pages = if w.kind == "imaging-rifp" {
            1..=10
        } else {
            1..=1
        };
        if w.base != expected || w.size % 0x1000 != 0 || !pages.contains(&(w.size / 0x1000)) {
            return Err("invalid preview/RIFP window".into());
        }
        let device: Box<dyn fujimod_emulator_devices::Device> = if w.kind == "imaging-rifp-io" {
            // Register-list DMA (see preview::Io): ticks from START to its done status.
            // Opt-in; a command-image scene adds source_luma to this window too.
            if w.options
                .keys()
                .any(|key| !matches!(key.as_str(), "queue_completion_us" | "source_luma"))
            {
                return Err("unknown imaging-rifp-io option".into());
            }
            match w.options.get("queue_completion_us") {
                None => Box::new(io.clone()),
                Some(value) => Box::new(
                    io.clone().with_queue_completion_ticks(
                        value
                            .as_integer()
                            .and_then(|n| u64::try_from(n).ok())
                            .and_then(|n| n.checked_mul(1000))
                            .ok_or("imaging-rifp-io queue_completion_us must be a bounded count")?,
                    ),
                ),
            }
        } else {
            let device = preview::Preview::new(w.kind == "imaging-rifp", io.clone(), &w.options)?
                .with_span(w.size)
                .with_statistics(statistics.clone())
                .with_frame_clock(sensor.clone());
            let device = if raw_movie {
                device.with_raw_movie()
            } else {
                device
            };
            Box::new(if still_path || movie_path || raw_movie {
                device.with_still_path(preview::StillPath {
                    sensor: sensor.clone(),
                    output: yc_output.clone(),
                    develop: still_path,
                    movie: movie_path,
                    film_lut: still_path.then(|| film_lut.clone()).flatten(),
                    calibration,
                })
            } else {
                device
            })
        };
        bus.register(w.base, w.size, device)?;
    }
    for w in windows.iter().filter(|w| w.kind == "imaging-buffer") {
        if w.base != buffer::BASE || w.size != 0x1000 {
            return Err("invalid input-buffer window".into());
        }
        // Option `completion_us`: a +0x40 start completes with interrupt 169 after that time.
        let device = match w.options.get("completion_us") {
            None => buffer::Buffer::default(),
            Some(_) => {
                buffer::Buffer::default().with_completion(ticks(&w.options, "completion_us")?)?
            }
        };
        bus.register(w.base, w.size, Box::new(device))?;
    }
    // RESZ 0xffd0c000 and RZL2 0xff984000: the completion stubs of 55-develop-stubs.toml that
    // also scale with the still path.
    // The advanced-filter scaler 0xff983000 is the same stub; it scales at every start, with
    // or without the still path (its live-view user reads the destination as the panel picture).
    // RESZ scales packed 4:2:2 at every start too: playback scales the JPEG decoder's picture
    // with it into the picture the panel shows (X100VI 1.31, PLAY on a card with a picture:
    // 14 RESZ starts; without the scaling the picture plane stays zero, green).
    for w in windows.iter().filter(|w| {
        matches!(
            w.kind.as_str(),
            "imaging-resz" | "imaging-rzl2" | "imaging-filter-scaler"
        )
    }) {
        use fujimod_emulator_xp5_imaging::imaging::still;
        let (layout, base) = match w.kind.as_str() {
            "imaging-resz" => (&still::RESZ, 0xffd0c000),
            "imaging-rzl2" => (&still::RZL2, 0xff984000),
            _ => (&still::FILTER, 0xff983000),
        };
        let always = w.kind == "imaging-filter-scaler";
        let scales = always || w.kind == "imaging-resz";
        if w.base != base || w.size != 0x1000 {
            return Err(format!("invalid {} window", w.kind));
        }
        let mut options = w.options.clone();
        options.remove("inline_source");
        let options: fujimod_emulator_xp5_io::completion_stub::Options =
            toml::Value::Table(options)
                .try_into()
                .map_err(|e| format!("{} options: {e}", w.kind))?;
        // XP5 board time is in nanoseconds.
        let stub = fujimod_emulator_xp5_io::completion_stub::CompletionStub::new(
            w.base, w.size, options, 1000,
        )?;
        bus.register(
            w.base,
            w.size,
            Box::new({
                let resz = still::Resz::with_layout(
                    layout,
                    w.base,
                    stub,
                    (still_path || scales).then(|| yc_output.clone()),
                );
                let resz = if movie_path && !always {
                    resz.with_movie_path(yc_output.clone())
                } else {
                    resz
                };
                if inline_source(w)? {
                    resz.with_raw_movie_path(yc_output.clone())
                } else {
                    resz
                }
            }),
        )?;
    }
    for w in windows.iter().filter(|w| w.kind == "imaging-input") {
        if w.base != 0xff946000 || w.size != 0x1000 {
            return Err("invalid input-engine window".into());
        }
        let mut device = input::Input::default();
        if w.options.contains_key("frame_period_us") || w.options.contains_key("frame_active_us") {
            device = device.with_cadence(
                ticks(&w.options, "frame_period_us")?,
                ticks(&w.options, "frame_active_us")?,
            )?;
        }
        let device = if retain_words(&w.options)? {
            device.with_retained_words()
        } else {
            device
        };
        // Option `idle_status`: word 15 reads as the engine's idle status (see `Input`).
        let device = match w.options.get("idle_status") {
            None => device,
            Some(value) => match value.as_bool() {
                Some(true) => device.with_idle_status(),
                Some(false) => device,
                None => return Err("idle_status must be a boolean".into()),
            },
        };
        // Option `busy_status`: word 15 bit 31 reads as the engine's busy status (see `Input`).
        let device = match w.options.get("busy_status") {
            None => device,
            Some(value) => match value.as_bool() {
                Some(true) => device.with_busy_status(),
                Some(false) => device,
                None => return Err("busy_status must be a boolean".into()),
            },
        };
        bus.register(w.base, w.size, Box::new(device))?;
    }
    for w in windows.iter().filter(|w| {
        matches!(
            w.kind.as_str(),
            "imaging-reset" | "movdc" | "imaging-resize"
        )
    }) {
        if w.size != 0x1000 {
            return Err("invalid imaging work window size".into());
        }
        let number = |key: &str| {
            w.options
                .get(key)
                .and_then(toml::Value::as_integer)
                .and_then(|n| u64::try_from(n).ok())
                .ok_or_else(|| format!("{} requires {key}", w.kind))
        };
        let work = match w.kind.as_str() {
            "imaging-reset" => work::Work::reset(w.base)?,
            // Live view follows the sensor's programmed exposure.
            "movdc" => work::Work::movdc(
                w.base,
                number("frame_period_us")?,
                u8::try_from(number("source_luma")?).map_err(|e| e.to_string())?,
            )?
            .with_exposure(sensor.exposure())
            .with_frame_clock(sensor.clone()),
            _ => work::Work::resize(w.base, number("completion_us")?)?,
        };
        let work = if retain_words(&w.options)? {
            work.with_retained_words()
        } else {
            work
        };
        // Option `stop_at_frame_end` (MOVDC): clearing the start bit finishes the frame.
        let work = match w.options.get("stop_at_frame_end") {
            None => work,
            Some(value) => match value.as_bool() {
                Some(true) => work.with_stop_at_frame_end(),
                Some(false) => work,
                None => return Err("stop_at_frame_end must be a boolean".into()),
            },
        };
        bus.register(w.base, w.size, Box::new(work))?;
    }
    for w in windows.iter().filter(|w| w.kind == "imaging-paf") {
        if w.base != 0xff976000 || w.size != 0x1000 {
            return Err("invalid PAF window".into());
        }
        let device = match w.options.get("completion_us") {
            None => paf::Paf::default(),
            Some(_) => paf::Paf::default().with_completion(ticks(&w.options, "completion_us")?)?,
        };
        let device = if retain_words(&w.options)? {
            device.with_retained_words()
        } else {
            device
        };
        bus.register(w.base, w.size, Box::new(device))?;
    }
    Ok(())
}

/// Whether the window's block moves still picture data between memory buffers: the RAW writer
/// (the sensor link's receiver), RIFP, RESZ, RZL2, the advanced-filter scaler and MIX. The input
/// block (`imaging-preview`) is not one: it writes the statistics banks, which are boot SRAM.
fn moves_still_pictures(window: &DeviceWindow) -> bool {
    matches!(
        window.kind.as_str(),
        "imaging-receiver"
            | "imaging-rifp"
            | "imaging-resz"
            | "imaging-rzl2"
            | "imaging-filter-scaler"
    ) || window.base == fujimod_emulator_xp5_imaging::imaging::mix::MIX_BASE
}

/// Give the still picture blocks their own view of the bus.
pub(crate) fn assign_bus_view(
    graph: &mut DeviceGraph,
    windows: &[DeviceWindow],
    view: BusView,
) -> Result<(), String> {
    let mut assigned = false;
    for window in windows.iter().filter(|window| moves_still_pictures(window)) {
        let device = graph.at(window.base)?;
        graph.assign_bus_view(device, view)?;
        assigned = true;
    }
    if !assigned {
        return Err("imaging RAM needs an imaging block".into());
    }
    Ok(())
}

/// The `{register, mask}` table of the imaging-sensor window option `key`, if present.
fn sensor_gate(options: &toml::Table, key: &str) -> Result<Option<(u16, u8)>, String> {
    let Some(value) = options.get(key) else {
        return Ok(None);
    };
    let field = |name: &str| {
        value
            .as_table()
            .and_then(|table| table.get(name))
            .and_then(toml::Value::as_integer)
    };
    let register = field("register").and_then(|n| u16::try_from(n).ok());
    let mask = field("mask")
        .and_then(|n| u8::try_from(n).ok())
        .filter(|mask| *mask != 0);
    match (register, mask, value.as_table().map(toml::Table::len)) {
        (Some(register), Some(mask), Some(2)) => Ok(Some((register, mask))),
        _ => Err(format!(
            "imaging-sensor {key} must be a {{register, mask}} table with a nonzero 8-bit mask"
        )),
    }
}

/// Bring-up option `retain_words`: unmodeled aligned words of the window read back their last
/// write instead of stopping as unmodeled. Off unless the manifest sets it.
fn retain_words(options: &toml::Table) -> Result<bool, String> {
    match options.get("retain_words") {
        None => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| "retain_words must be a boolean".to_string()),
    }
}

/// Format codes (+0xdc bits 18..16) of the still RAW channel taken as 16-bit containers: code 5
/// (X-T5 4.31 still capture: pitch 0x3d80 = 7872 x 2 bytes for 7776 samples a line), code 0
/// (assumed), and the codes `XT5_STILL_RAW16` lists (comma-separated, 0..7), a host input for
/// bring-up. A pitch of 1.5 up to 2 bytes a sample (0x2d90 for 7776 samples after a MOVIE ->
/// STILL switch) is packed 12-bit whatever the code; see `sensor::StillChannel`.
fn still_raw16_codes() -> Result<u8, String> {
    let mut codes = 1u8 | 1 << 5;
    for code in std::env::var("XT5_STILL_RAW16")
        .unwrap_or_default()
        .split(',')
    {
        let code = code.trim();
        if code.is_empty() {
            continue;
        }
        match code.parse::<u8>() {
            Ok(n) if n < 8 => codes |= 1 << n,
            _ => return Err(format!("XT5_STILL_RAW16: {code} is not a format code 0..7")),
        }
    }
    Ok(codes)
}

/// The still read-out's optical black (samples, lines) where the body's sensor declares none.
const STILL_OPTICAL_BLACK: (u32, u32) = (24, 66);

fn still_optical_black(options: &toml::Table) -> Result<(u32, u32), String> {
    let Some(value) = options.get("still_optical_black") else {
        return Ok(STILL_OPTICAL_BLACK);
    };
    let margins = value.as_array().and_then(|a| match a.as_slice() {
        [samples, lines] => Some((
            u32::try_from(samples.as_integer()?).ok()?,
            u32::try_from(lines.as_integer()?).ok()?,
        )),
        _ => None,
    });
    margins.ok_or_else(|| "imaging-sensor still_optical_black must be [samples, lines]".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::{Cx, test_host::recording::RecordingHost};

    #[test]
    fn the_still_optical_black_follows_the_sensor_option() {
        let parse = |text: &str| still_optical_black(&toml::from_str(text).unwrap());
        assert_eq!(parse(""), Ok((24, 66)));
        assert_eq!(parse("still_optical_black = [24, 36]"), Ok((24, 36)));
        assert!(parse("still_optical_black = [24]").is_err());
        assert!(parse("still_optical_black = [-1, 36]").is_err());
    }

    /// The X-T5 4.31 manifest's RESZ and RZL2 windows register as their scaling stubs.
    #[test]
    fn the_xt5_resz_and_rzl2_windows_register() {
        let mut windows = crate::boot::xt5_windows(&["imaging-resz", "imaging-rzl2"]);
        windows.sort_by(|a, b| a.kind.cmp(&b.kind));
        assert_eq!(
            windows
                .iter()
                .map(|w| (w.kind.as_str(), w.base))
                .collect::<Vec<_>>(),
            [("imaging-resz", 0xffd0c000), ("imaging-rzl2", 0xff984000)]
        );
        let mut bus = DeviceGraph::new();
        register_all(
            &mut bus,
            &windows,
            &fujimod_emulator_devices::xp5::pins::Pins::shared(),
            None,
            Default::default(),
        )
        .unwrap();
        let mut moved = windows[1].clone();
        moved.base = 0xff983000;
        assert!(
            register_all(
                &mut DeviceGraph::new(),
                &[moved],
                &fujimod_emulator_devices::xp5::pins::Pins::shared(),
                None,
                Default::default(),
            )
            .is_err()
        );
    }

    /// Only the blocks that move still picture data get the view; the input block, whose DMA
    /// fills the statistics banks in boot SRAM, and the display keep the board's memory map.
    #[test]
    fn the_bus_view_goes_to_the_still_picture_blocks_only() {
        let resolved =
            fujimod_catalog_resolution::ResolvedConfiguration::bundled("xh2s-730").unwrap();
        let mut windows =
            crate::boot::device_windows(&resolved, &crate::boot::catalog_dram(&resolved)).unwrap();
        let Some(fujimod_catalog_configuration::RunScene::Xp5(scene)) =
            &resolved.configuration.scene
        else {
            panic!("the run has an XP5 scene");
        };
        crate::boot::apply_run_scene(&resolved, &mut windows, scene, 1_000_000_000).unwrap();
        windows.retain(|window| {
            window.kind.starts_with("imaging-") && window.kind != "imaging-fcnv"
                || window.kind == "movdc"
        });
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        let mut graph = DeviceGraph::new();
        register_all(&mut graph, &windows, &pins, None, Default::default()).unwrap();
        assert!(graph.nodes.iter().all(|node| node.bus_view.is_none()));
        let view = BusView::new(0xf000_0000, 0x1000_0000, 0x2_0000_0000).unwrap();
        assign_bus_view(&mut graph, &windows, view).unwrap();
        let mut bases = graph
            .nodes
            .iter()
            .filter(|node| node.bus_view == Some(view))
            .map(|node| node.mappings[0].base)
            .collect::<Vec<_>>();
        bases.sort_unstable();
        assert_eq!(
            bases,
            [
                0xff94_0000, // sensor link receivers
                0xff94_1000,
                0xff98_3000, // filter scaler
                0xff98_4000, // RZL2
                0xffd0_2000, // RIFP
                0xffd0_c000, // RESZ
            ]
        );
        let preview = graph.at(0xff97_4000).unwrap();
        assert!(graph.nodes[preview].bus_view.is_none());
        assert!(assign_bus_view(&mut graph, &[], view).is_err());
    }

    #[test]
    fn mix_is_a_still_picture_block_and_other_completion_stubs_are_not() {
        let resolved =
            fujimod_catalog_resolution::ResolvedConfiguration::bundled("xh2s-730").unwrap();
        let windows =
            crate::boot::device_windows(&resolved, &crate::boot::catalog_dram(&resolved)).unwrap();
        let stubs = windows
            .iter()
            .filter(|window| window.kind == "completion-stub" && moves_still_pictures(window))
            .map(|window| window.base)
            .collect::<Vec<_>>();
        assert_eq!(stubs, [0xffd2_2000]);
    }

    /// A statistics window marked `ram` registers no device over the guest's RAM; an unmarked
    /// one is the statistics device.
    #[test]
    fn a_ram_statistics_window_registers_no_device() {
        let windows = crate::boot::xt5_windows(&["imaging-statistics"]);
        assert_eq!(windows.len(), 1);
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        let mut graph = DeviceGraph::new();
        register_all(&mut graph, &windows, &pins, None, Default::default()).unwrap();
        assert!(graph.at(STATISTICS_BASE).is_ok());
        let mut ram = windows.clone();
        ram[0]
            .options
            .insert("ram".into(), toml::Value::Boolean(true));
        let mut graph = DeviceGraph::new();
        register_all(&mut graph, &ram, &pins, None, Default::default()).unwrap();
        assert!(graph.at(STATISTICS_BASE).is_err());
        ram[0].options.insert("ram".into(), toml::Value::Integer(1));
        assert!(
            register_all(
                &mut DeviceGraph::new(),
                &ram,
                &pins,
                None,
                Default::default()
            )
            .is_err()
        );
    }

    /// The sensor gates come only from `{register, mask}` tables on the window: no option is
    /// no gate, and the retired boolean escape options are refused.
    #[test]
    fn sensor_gates_are_the_window_tables() {
        let options: toml::Table = toml::from_str(
            "read_gate = { register = 0x59, mask = 4 }\nstandby_gate = false\n\
             wide = { register = 0x10000, mask = 1 }\nzero = { register = 0, mask = 0 }\n\
             extra = { register = 0, mask = 1, value = 1 }",
        )
        .unwrap();
        assert_eq!(sensor_gate(&options, "read_gate"), Ok(Some((0x59, 4))));
        assert_eq!(sensor_gate(&options, "absent"), Ok(None));
        for key in ["standby_gate", "wide", "zero", "extra"] {
            assert!(sensor_gate(&options, key).is_err(), "{key}");
        }
        let mut windows = crate::boot::xt5_windows(&["imaging-sensor"]);
        windows[0]
            .options
            .insert("read_gate".into(), toml::Value::Boolean(false));
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        assert!(
            register_all(
                &mut DeviceGraph::new(),
                &windows,
                &pins,
                None,
                Default::default()
            )
            .is_err()
        );
    }

    #[test]
    fn sensor_single_read_descriptor_is_opt_in() {
        const SENSOR: u64 = 0xff948000;
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        for selected in [None, Some(false), Some(true)] {
            let mut windows = crate::boot::xt5_windows(&["imaging-sensor"]);
            if let Some(selected) = selected {
                windows[0].options.insert(
                    "single_read_descriptor".into(),
                    toml::Value::Boolean(selected),
                );
            }
            let mut graph = DeviceGraph::new();
            register_all(&mut graph, &windows, &pins, None, Default::default()).unwrap();
            let index = graph.at(SENSOR).unwrap();
            let command = &mut graph.nodes[index].device;
            let mut host = RecordingHost {
                ram: vec![0x82, 0, 0x12, 0, 0, 0, 0, 0],
                ..Default::default()
            };
            let mut cx = Cx::new(&mut host, 0, 0, index);
            for (offset, value) in [(0x208, 0x30401), (0x210, 0), (0x218, 8), (0x204, 1)] {
                command.write(&mut cx, SENSOR + offset, 4, value);
            }
            assert_eq!(cx.refusal().is_none(), selected == Some(true));
            assert_eq!(
                command.next_deadline(host.now).is_some(),
                selected == Some(true)
            );
        }
        let mut windows = crate::boot::xt5_windows(&["imaging-sensor"]);
        windows[0]
            .options
            .insert("single_read_descriptor".into(), toml::Value::Integer(1));
        assert!(
            register_all(
                &mut DeviceGraph::new(),
                &windows,
                &pins,
                None,
                Default::default()
            )
            .is_err()
        );
    }

    /// The X-T5 4.31 manifest's 0xff983000 window registers as the advanced-filter scaler, and
    /// only at that base.
    #[test]
    fn the_xt5_filter_scaler_window_registers() {
        let windows = crate::boot::xt5_windows(&["imaging-filter-scaler"]);
        assert_eq!(
            windows.iter().map(|w| w.base).collect::<Vec<_>>(),
            [0xff983000]
        );
        assert_eq!(
            windows[0]
                .options
                .get("irq")
                .and_then(toml::Value::as_integer),
            Some(204)
        );
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        register_all(
            &mut DeviceGraph::new(),
            &windows,
            &pins,
            None,
            Default::default(),
        )
        .unwrap();
        let mut moved = windows[0].clone();
        moved.base = 0xff984000;
        assert!(
            register_all(
                &mut DeviceGraph::new(),
                &[moved],
                &pins,
                None,
                Default::default()
            )
            .is_err()
        );
    }

    /// X-S20 3.30 switches to the viewfinder with no eye at it: the sensor sleeps and the links
    /// stop, but the timing generator runs (+0x184, 0x01357fe0) and live view waits for its frame
    /// starts (+0x144 bits 0 and 1). Without the generator no frame starts.
    #[test]
    fn the_timing_generator_starts_frames_without_a_streaming_sensor() {
        const SENSOR: u64 = 0xff948000;
        for running in [true, false] {
            let mut windows = crate::boot::xt5_windows(&["imaging-sensor", "imaging-receiver"]);
            for window in windows.iter_mut().filter(|w| w.kind == "imaging-receiver") {
                window
                    .options
                    .insert("frame_period_us".into(), toml::Value::Integer(33333));
            }
            let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
            let mut graph = DeviceGraph::new();
            register_all(&mut graph, &windows, &pins, None, Default::default()).unwrap();
            let sensor = graph.at(SENSOR).unwrap();
            let receiver = graph.at(0xff940000).unwrap();
            let mut host = RecordingHost::default();
            for (offset, value) in [(0x140, 7), (0x188, 0), (0x184, u64::from(running))] {
                graph.nodes[sensor].device.write(
                    &mut Cx::new(&mut host, 0, 0, sensor),
                    SENSOR + offset,
                    4,
                    value,
                );
            }
            let deadline = graph.nodes[receiver].device.next_deadline(host.now);
            assert_eq!(deadline.is_some(), running);
            graph.nodes[receiver]
                .device
                .advance(&mut Cx::new(&mut host, 0, 0, receiver));
            if let Some(frame) = graph.nodes[receiver].device.next_deadline(host.now) {
                host.now = frame;
            }
            graph.nodes[receiver]
                .device
                .advance(&mut Cx::new(&mut host, 0, 0, receiver));
            let pending = graph.nodes[sensor].device.read(
                &mut Cx::new(&mut host, 0, 0, sensor),
                SENSOR + 0x144,
                4,
            );
            assert_eq!(pending, if running { 3 } else { 0 });
        }
    }

    /// The live view output completes with the receiver's frames, also while the sensor sleeps and
    /// only the timing generator runs. X-T5 4.32 live view, readout 35: 65500 lines are no frame
    /// length, so these frames last the receiver's period.
    #[test]
    fn the_live_view_output_follows_the_frames_of_the_receiver() {
        let kinds = ["imaging-sensor", "imaging-receiver", "movdc"];
        let mut windows = crate::boot::xt5_windows(&kinds);
        for (kind, key, value) in [
            ("imaging-receiver", "frame_period_us", 33_333),
            ("movdc", "frame_period_us", 20_000),
            ("movdc", "source_luma", 128),
        ] {
            for window in windows.iter_mut().filter(|w| w.kind == kind) {
                let value = toml::Value::Integer(value);
                window.options.insert(key.into(), value);
            }
        }
        let pins = fujimod_emulator_devices::xp5::pins::Pins::shared();
        let mut graph = DeviceGraph::new();
        register_all(&mut graph, &windows, &pins, None, Default::default()).unwrap();
        // Sensor register 0x01 = 35 and shutter line 0x18 = 64, sent at 0x204.
        let mut host = RecordingHost {
            ram: vec![0x81, 0, 1, 35, 0, 0, 0, 0, 0x81, 0, 0x18, 64, 0, 0, 0, 0],
            ..Default::default()
        };
        let [sensor, receiver, output] = [0xff948000, 0xff940000, 0xff970000];
        let mut at = |now, base, writes: &[(u64, u64)]| {
            host.now = now;
            let node = graph.at(base).unwrap();
            let device = &mut graph.nodes[node].device;
            let mut cx = Cx::new(&mut host, 0, 0, node);
            for (offset, value) in writes {
                device.write(&mut cx, base + offset, 4, *value);
            }
            device.advance(&mut cx);
            assert!(cx.refusal().is_none());
            device.next_deadline(now)
        };
        at(0, sensor, &[(0x194, 65_500), (0x198, 228), (0x184, 1)]);
        let sent = at(0, sensor, &[(0x208, 0x10402), (0x218, 8), (0x204, 1)]).unwrap();
        at(sent, sensor, &[]);
        let start = at(sent, receiver, &[]).unwrap();
        assert_eq!(start, sent + 33_333_000);
        let end = at(start, receiver, &[]).unwrap();
        assert_eq!(at(start, output, &[(4, 1)]), Some(end + 33_333_001));
    }
}

use crate::protocol::{Event, Request, command_args};
use crate::usb::UsbShare;
use fujimod_emulator_devices::graphics::scanout::Frame;
use fujimod_emulator_session::Session;
use fujimod_usb::share_owner::DeviceShare;
use fujimod_webrtc::{HostEvent, LoopbackRoom, PeerSocket, VideoFrame, VideoSender};
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
    UsageType,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

const MAX_MESSAGES_PER_TICK: usize = 64;
/// Video target for one controller.
const VIDEO_BITS_PER_SECOND: u32 = 3_000_000;
/// A keyframe at least this often lets a controller recover from loss.
const KEYFRAME_INTERVAL: Duration = Duration::from_secs(1);
/// How often controllers hear the camera's speed.
const METRICS_INTERVAL: Duration = Duration::from_millis(500);
/// Speed spans about this much wall time, so menus and live view read alike.
const SPEED_WINDOW: Duration = Duration::from_secs(2);
/// How often the session log notes the camera's time and speed.
const STATUS_INTERVAL: Duration = Duration::from_secs(10);
/// The shortest press a camera sees, in camera time. A quick click or trackpad
/// tap lifts after 16 to 33 ms, and an X-T20's key scan drops a 16 ms press,
/// so a release that comes sooner waits until this much camera time has passed.
const MIN_PRESS_MS: u64 = 100;

/// Releases held back until their press has lasted [`MIN_PRESS_MS`].
#[derive(Default)]
struct Releases {
    /// Each pressed button's guest tick at its press.
    pressed: BTreeMap<String, u64>,
    /// Buttons let go too soon, with the guest tick from which to release them.
    due: Vec<(String, u64)>,
    /// Presses the camera cannot take before such a release, oldest first.
    waiting: VecDeque<WaitingPress>,
}

/// A press held back by another button's release.
struct WaitingPress {
    id: String,
    stage: Option<String>,
    /// Let go while it waited.
    released: bool,
}

impl Releases {
    /// A press at `now`. A release still waiting for this button goes first,
    /// so two quick taps stay two presses; returns it to send before the press.
    fn press(&mut self, id: &str, now: u64) -> Option<String> {
        let waiting = self.due.iter().position(|(due, _)| due == id);
        let earlier = waiting.map(|index| self.due.remove(index).0);
        self.pressed.insert(id.to_owned(), now);
        earlier
    }

    /// A release at `now`; true when it may go to the camera now.
    fn release(&mut self, id: &str, now: u64, min_ticks: u64) -> bool {
        if self.release_waiting(id) {
            return false;
        }
        let Some(at) = self.pressed.remove(id) else {
            return true;
        };
        if now >= at.saturating_add(min_ticks) {
            return true;
        }
        self.due.push((id.to_owned(), at + min_ticks));
        false
    }

    /// The held-back releases whose time has come by `now`.
    fn ready(&mut self, now: u64) -> Vec<String> {
        let (ready, waiting) = std::mem::take(&mut self.due)
            .into_iter()
            .partition(|(_, due)| *due <= now);
        self.due = waiting;
        ready.into_iter().map(|(id, _)| id).collect()
    }

    /// Press `id` on the camera. Two buttons of one circuit may have no contact
    /// state together, so a press refused only because a release is held back
    /// waits for it, and later presses line up behind it. Any other refusal,
    /// such as for a button still held down, is returned.
    fn send_press(
        &mut self,
        session: &mut Session,
        id: &str,
        stage: Option<&str>,
    ) -> Result<(), String> {
        let refused = || session.admit_contact_input(id, stage, false).is_err();
        if !self.waiting.is_empty() || !self.due.is_empty() && refused() {
            let releases = self.due.iter().map(|(due, _)| due.as_str());
            session.admit_press_after(releases, id, stage)?;
            self.waiting.push_back(WaitingPress {
                id: id.to_owned(),
                stage: stage.map(str::to_owned),
                released: false,
            });
            return Ok(());
        }
        if let Some(earlier) = self.press(id, session.board.now()) {
            session.contact_input(&earlier, None, true)?;
        }
        session.contact_input(id, stage, false)
    }

    /// Note the release of a press that still waits; false when none does.
    fn release_waiting(&mut self, id: &str) -> bool {
        let press = self.waiting.iter_mut().rfind(|press| press.id == id);
        press.is_some_and(|press| !std::mem::replace(&mut press.released, true))
    }

    /// Send the waiting presses the camera can take now, each once the input
    /// before it has left the contact queue. A press let go meanwhile lasts
    /// `min_ticks` from here, and another tap of its button waits for that
    /// release. A press refused here is logged and dropped.
    fn send_waiting(&mut self, session: &mut Session, min_ticks: u64) {
        while let Some(WaitingPress { id, stage, .. }) = self.waiting.front() {
            let stage = stage.as_deref();
            let refused = || session.admit_contact_input(id, stage, false).is_err();
            let queue = session.contact_driver.as_ref().map(|driver| driver.state());
            if queue.is_some_and(|queue| queue.pending > 0 || queue.active.is_some())
                || self.due.iter().any(|(due, _)| due == id)
                || !self.due.is_empty() && refused()
            {
                return;
            }
            if let Err(error) = session.contact_input(id, stage, false) {
                eprintln!("FUJIMOD gui command failed: press: {error}");
            }
            let press = self.waiting.pop_front().expect("a waiting press");
            let now = session.board.now();
            if press.released {
                self.due.push((press.id, now + min_ticks));
            } else {
                self.pressed.insert(press.id, now);
            }
        }
    }
}

const POWER_SWITCH_ID: &str = "power_switch";

fn power_switch_control() -> fujimod_emulator_session::contact_driver::ControlInput {
    use fujimod_emulator_session::contact_driver::{ControlChoice, ControlInput};
    ControlInput {
        id: POWER_SWITCH_ID.to_owned(),
        label: "ON/OFF switch".to_owned(),
        kind: "switch".to_owned(),
        supported: true,
        unavailable: None,
        positions: Some(vec![
            ControlChoice {
                id: "ON".to_owned(),
                label: "ON".to_owned(),
            },
            ControlChoice {
                id: "OFF".to_owned(),
                label: "OFF".to_owned(),
            },
        ]),
        initial: Some("ON".to_owned()),
        power_on_position: Some("ON".to_owned()),
        relative: None,
        width: None,
        height: None,
        stages: None,
    }
}

/// A camera session a desktop window drives: any processor, any host.
pub trait Run {
    fn session(&self) -> &Session;
    fn session_mut(&mut self) -> &mut Session;
    /// Guest board ticks in one second of camera time.
    fn ticks_per_second(&self) -> u64;
    /// Advance the guest by one bounded slice.
    fn step(&mut self) -> Result<(), String>;
    /// Advance the guest about a millisecond while a host waits on a device.
    fn settle(&mut self) -> Result<(), String>;
    /// LCD images shown since the last call.
    fn frames(&mut self) -> Result<Vec<Frame>, String>;
    /// Whether this body exposes an XP4 power-controller ON/OFF switch.
    fn has_xp4_power_switch(&self) -> bool {
        false
    }
    /// Move the XP4 power switch (`true` = ON, `false` = OFF).
    fn set_xp4_power_switch(&mut self, _on: bool) -> Result<(), String> {
        Err("XP4 power switch is not supported on this body".to_owned())
    }
    /// Cold-restart the camera session (power off and back on).
    fn power_cycle(&mut self) -> Result<(), String> {
        Err("power cycle is not supported on this session".to_owned())
    }
    /// End the run and report it.
    fn finish(self) -> Result<Value, String>
    where
        Self: Sized;
}

/// The share link a controller opens to join a camera's room.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub url: String,
}

/// The share room a camera is served in, known before the camera is opened.
pub struct Room {
    endpoint: Endpoint,
    events: mpsc::Receiver<HostEvent>,
    _room: Arc<LoopbackRoom>,
}

impl Room {
    /// A room on this machine for the desktop window. Its link names no
    /// site: the window reads only the ticket in its fragment.
    pub fn loopback() -> Result<Self, String> {
        let room =
            Arc::new(LoopbackRoom::start("http://localhost").map_err(|error| error.to_string())?);
        let (send, events) = mpsc::channel();
        let watched = Arc::clone(&room);
        std::thread::Builder::new()
            .name("fujimod-viewer-room".into())
            .spawn(move || {
                while let Ok(event) = futures_lite::future::block_on(watched.room().next_event()) {
                    if send.send(event).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            endpoint: Endpoint {
                url: room.link().to_owned(),
            },
            events,
            _room: room,
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Wait for the first controller to join. `abandoned` gives up the wait.
    pub fn join(self, abandoned: &mut dyn FnMut() -> bool) -> Result<Viewer, String> {
        let mut viewer = Viewer {
            room: self,
            joining: Vec::new(),
            usb: None,
            usb_controllers: BTreeSet::new(),
            controllers: Vec::new(),
            holds: BTreeMap::new(),
            latest: None,
            sequence: 0,
            catalog: None,
            pending_releases: Vec::new(),
            releases: Releases::default(),
            min_press_ticks: 0,
            pending_positions: BTreeMap::new(),
            pace: None,
            real_time: None,
            power_switch_on: true,
        };
        while viewer.joining.is_empty() {
            if abandoned() {
                return Err("desktop window closed".into());
            }
            match viewer.room.events.recv_timeout(Duration::from_millis(10)) {
                Ok(event) => viewer.event(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("share room closed".into());
                }
            }
        }
        Ok(viewer)
    }
}

/// Serve `run` in its room while its host is `open` (for a desktop window,
/// [`crate::launch::Window::open`]); controllers joining and leaving do not end the run.
pub fn serve<R: Run>(
    mut run: R,
    room: Room,
    open: &mut dyn FnMut() -> bool,
) -> Result<Value, String> {
    let mut viewer = room.join(&mut || !open())?;
    crate::log::serving(true);
    let served = (|| {
        while open() {
            crate::log::beat();
            viewer.service(&mut run)?;
            if run.session().board.is_powered_off() {
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
            run.step()?;
            let frames = run.frames()?;
            viewer.show(&frames)?;
            viewer.finish_step(&run);
        }
        Ok::<_, String>(())
    })();
    crate::log::serving(false);
    if let Err(error) = &served {
        eprintln!("FUJIMOD session stopped: {error}");
    }
    served?;
    run.finish()
}

fn identity(session: &Session, key: &str) -> String {
    session.definition[key]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// One controller's video: a background encoder thread fed by a 1-slot
/// latest-frame mailbox so software H.264 encoding never stalls guest execution.
struct Video {
    mailbox: Arc<(std::sync::Mutex<VideoMailbox>, std::sync::Condvar)>,
    /// Sequence of the last frame queued for this controller.
    sent: u64,
}

struct VideoMailbox {
    pending: Option<Frame>,
    closed: bool,
}

impl Drop for Video {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.mailbox.0.lock() {
            guard.closed = true;
            self.mailbox.1.notify_one();
        }
    }
}

impl Video {
    fn spawn(sender: VideoSender) -> Result<Self, String> {
        let mut enc = encoder()?;
        let mailbox = Arc::new((
            std::sync::Mutex::new(VideoMailbox {
                pending: None,
                closed: false,
            }),
            std::sync::Condvar::new(),
        ));
        let worker_mailbox = Arc::clone(&mailbox);
        std::thread::Builder::new()
            .name("fujimod-video-encoder".into())
            .spawn(move || {
                let mut sent_at = Instant::now();
                let mut keyframe_at: Option<Instant> = None;
                loop {
                    let frame = {
                        let Ok(mut guard) = worker_mailbox.0.lock() else {
                            break;
                        };
                        while guard.pending.is_none() && !guard.closed {
                            guard = match worker_mailbox.1.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if guard.closed {
                            break;
                        }
                        guard.pending.take()
                    };
                    let Some(frame) = frame else {
                        continue;
                    };
                    if !sender.wants_frame() {
                        std::thread::sleep(Duration::from_millis(10));
                        if let Ok(mut guard) = worker_mailbox.0.lock()
                            && guard.pending.is_none()
                            && !guard.closed
                        {
                            guard.pending = Some(frame);
                        }
                        continue;
                    }
                    let now = Instant::now();
                    if keyframe_at.is_none_or(|at| now.duration_since(at) >= KEYFRAME_INTERVAL) {
                        enc.force_intra_frame();
                        keyframe_at = Some(now);
                    }
                    if let Ok(data) = encode(&mut enc, &frame) {
                        let duration = now.duration_since(sent_at);
                        sent_at = now;
                        let _ = sender.send(VideoFrame { data, duration });
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { mailbox, sent: 0 })
    }
}

struct Controller {
    id: String,
    socket: PeerSocket,
    video: Option<Video>,
    catalog_sent: bool,
    last_state: Option<String>,
}

/// The controllers joined to a camera's room. It never owns the session: its
/// host calls [`Viewer::service`] between guest slices and [`Viewer::show`]
/// with new images.
pub struct Viewer {
    room: Room,
    /// Controllers whose first message has not arrived; it names their protocol.
    joining: Vec<(String, PeerSocket)>,
    /// The camera's USB port, shared once a controller asks for it.
    usb: Option<UsbShare>,
    /// Controllers speaking the USB share protocol.
    usb_controllers: BTreeSet<String>,
    controllers: Vec<Controller>,
    /// For each held button, the controllers holding it.
    holds: BTreeMap<String, BTreeSet<String>>,
    /// The newest LCD image, replaced by each changed one.
    latest: Option<Frame>,
    sequence: u64,
    catalog: Option<String>,
    /// Buttons whose last holder left, released before the next command.
    pending_releases: Vec<String>,
    /// Releases that came too soon after their press, held back.
    releases: Releases,
    /// [`MIN_PRESS_MS`] in guest ticks.
    min_press_ticks: u64,
    /// Dial/switch positions saved across a power cycle, applied once the
    /// rebooted session connects its physical controls.
    pending_positions: BTreeMap<String, String>,
    pace: Option<Pace>,
    /// Wall time and guest tick from which a real-time run is held to the clock.
    real_time: Option<(Instant, u64)>,
    /// Current XP4 power switch position (`true` = ON, `false` = OFF).
    power_switch_on: bool,
}

/// Guest ticks sampled against wall time.
struct Pace {
    started: (Instant, u64),
    samples: VecDeque<(Instant, u64)>,
    published: Instant,
    logged: Instant,
}

impl Viewer {
    fn event(&mut self, event: HostEvent) {
        match event {
            HostEvent::Controller(id, socket) => self.joining.push((id, socket)),
            HostEvent::Left(id) => self.leave(&id),
        }
    }

    /// Admit a controller whose first message was `first`: the USB share
    /// protocol goes to the camera's USB port, anything else is the viewer's.
    fn admit(
        &mut self,
        run: &mut dyn Run,
        id: String,
        socket: PeerSocket,
        first: Vec<u8>,
    ) -> Result<(), String> {
        eprintln!("FUJIMOD gui controller joined {id}");
        if DeviceShare::opens(&first) {
            if self.usb.is_none() {
                match UsbShare::connect(run, &self.room.endpoint.url) {
                    Ok(usb) => self.usb = Some(usb),
                    Err(error) => {
                        eprintln!("emulated USB port unavailable: {error}");
                        return Ok(());
                    }
                }
            }
            let usb = self.usb.as_ref().expect("USB port shared");
            usb.share
                .serve(id.clone(), socket, first)
                .map_err(|error| error.to_string())?;
            self.usb_controllers.insert(id);
            return Ok(());
        }
        let video = socket.video().map(Video::spawn);
        let video = video.transpose()?;
        self.controllers.push(Controller {
            id,
            socket,
            video,
            catalog_sent: false,
            last_state: None,
        });
        let index = self.controllers.len() - 1;
        if let Some(event) = self.receive(run, index, &first) {
            self.send(index, event);
        }
        Ok(())
    }

    /// A controller has gone: drop it and let go of every button it held.
    fn leave(&mut self, id: &str) {
        eprintln!("FUJIMOD gui controller left {id}");
        self.joining.retain(|(joining, _)| joining != id);
        self.usb_controllers.remove(id);
        self.controllers.retain(|controller| controller.id != id);
        let held: Vec<String> = self
            .holds
            .iter_mut()
            .filter_map(|(control, holders)| {
                (holders.remove(id) && holders.is_empty()).then(|| control.clone())
            })
            .filter(|control| !self.releases.release_waiting(control))
            .collect();
        self.pending_releases.extend(held);
    }

    /// The control catalog, once the session's controls are connected.
    fn catalog(&mut self, session: &Session) -> Result<Option<String>, String> {
        if self.catalog.is_none() && session.control_state().is_ok() {
            let firmware = identity(session, "firmware_id");
            let selection = fujimod_catalog::reference::ReferenceCatalog::bundled()?
                .resolve_firmware(&firmware)?;
            let controls = selection
                .physical_controls
                .ok_or_else(|| format!("{} has no physical controls catalog", selection.body.id))?;
            self.catalog = Some(
                Event::Catalog {
                    configuration: identity(session, "configuration_id"),
                    model: selection.body.id.to_uppercase(),
                    body: selection.body.id,
                    firmware,
                    controls,
                }
                .json()?,
            );
        }
        Ok(self.catalog.clone())
    }

    /// Apply the controllers' pending commands to `run` and send them the
    /// control state.
    pub fn service(&mut self, run: &mut dyn Run) -> Result<(), String> {
        while let Ok(event) = self.room.events.try_recv() {
            self.event(event);
        }
        self.min_press_ticks = run.ticks_per_second() * MIN_PRESS_MS / 1000;
        for control in self.releases.ready(run.session().board.now()) {
            run.session_mut().contact_input(&control, None, true)?;
        }
        for control in std::mem::take(&mut self.pending_releases) {
            run.session_mut().contact_input(&control, None, true)?;
        }
        self.releases
            .send_waiting(run.session_mut(), self.min_press_ticks);
        for (id, mut socket) in std::mem::take(&mut self.joining) {
            match socket.try_receive() {
                None => self.joining.push((id, socket)),
                Some(Ok(first)) => self.admit(run, id, socket, first)?,
                Some(Err(_)) => {}
            }
        }
        if let Some(usb) = &mut self.usb {
            usb.service(run);
        }
        let mut gone = Vec::new();
        for index in 0..self.controllers.len() {
            for _ in 0..MAX_MESSAGES_PER_TICK {
                match self.controllers[index].socket.try_receive() {
                    None => break,
                    Some(Ok(bytes)) => {
                        if let Some(event) = self.receive(run, index, &bytes) {
                            self.send(index, event);
                        }
                    }
                    Some(Err(_)) => {
                        gone.push(self.controllers[index].id.clone());
                        break;
                    }
                }
            }
        }
        for id in gone {
            self.leave(&id);
        }
        for control in std::mem::take(&mut self.pending_releases) {
            run.session_mut().contact_input(&control, None, true)?;
        }
        if !self.pending_positions.is_empty() && run.session().control_state().is_ok() {
            for (id, pos) in std::mem::take(&mut self.pending_positions) {
                let _ = run.session_mut().set_position(&id, &pos);
            }
        }
        self.publish_state(run);
        Ok(())
    }

    /// Keep the newest of `frames` and encode it for each controller whose
    /// track has sent the previous frame.
    pub fn show(&mut self, frames: &[Frame]) -> Result<(), String> {
        if let Some(frame) = frames.iter().max_by_key(|frame| frame.sequence)
            && self.latest.as_ref().is_none_or(|latest| {
                !Arc::ptr_eq(&latest.rgba, &frame.rgba)
                    && (latest.output != frame.output
                        || latest.sequence != frame.sequence
                        || latest.rgba != frame.rgba)
            })
        {
            self.latest = Some(frame.clone());
            self.sequence += 1;
        }
        let Some(frame) = &self.latest else {
            return Ok(());
        };
        for controller in &mut self.controllers {
            let Some(video) = &mut controller.video else {
                continue;
            };
            if video.sent == self.sequence {
                continue;
            }
            if let Ok(mut guard) = video.mailbox.0.lock() {
                guard.pending = Some(frame.clone());
                video.sent = self.sequence;
                video.mailbox.1.notify_one();
            }
        }
        Ok(())
    }

    /// Publish the run's speed and apply its speed limit after a live guest step.
    pub fn finish_step(&mut self, run: &dyn Run) {
        self.publish_metrics(run);
        self.hold_to_real_time(run);
    }

    /// In real time, wait while the guest is ahead of the wall clock, at most a frame.
    fn hold_to_real_time(&mut self, run: &dyn Run) {
        let Some((wall, start)) = self.real_time else {
            return;
        };
        let rate = run.ticks_per_second().max(1) as f64;
        let ahead = run.session().board.now().saturating_sub(start) as f64 / rate
            - wall.elapsed().as_secs_f64();
        if ahead > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(ahead.min(1.0 / 60.0)));
        }
    }

    /// Send each controller the camera's speed against real time.
    pub fn publish_metrics(&mut self, run: &dyn Run) {
        let (now, ticks) = (Instant::now(), run.session().board.now());
        let pace = self.pace.get_or_insert_with(|| Pace {
            started: (now, ticks),
            samples: VecDeque::from([(now, ticks)]),
            published: now,
            logged: now,
        });
        if now.duration_since(pace.published) < METRICS_INTERVAL {
            return;
        }
        pace.published = now;
        pace.samples.push_back((now, ticks));
        while pace.samples.len() > 2 && now.duration_since(pace.samples[1].0) >= SPEED_WINDOW {
            pace.samples.pop_front();
        }
        let rate = run.ticks_per_second().max(1) as f64;
        let ratio = |(wall, guest): (Instant, u64)| {
            let elapsed = now.duration_since(wall).as_secs_f64();
            if elapsed > 0.0 {
                ticks.saturating_sub(guest) as f64 / rate / elapsed
            } else {
                0.0
            }
        };
        let event = Event::Metrics {
            guest_ticks: ticks,
            virtual_seconds: ticks.saturating_sub(pace.started.1) as f64 / rate,
            wall_seconds: now.duration_since(pace.started.0).as_secs_f64(),
            speed: ratio(pace.samples[0]),
            average_speed: ratio(pace.started),
        };
        if let Event::Metrics {
            virtual_seconds,
            speed,
            ..
        } = &event
            && now.duration_since(pace.logged) >= STATUS_INTERVAL
        {
            pace.logged = now;
            eprintln!(
                "FUJIMOD status camera_time={virtual_seconds:.1}s speed={:.0}% controllers={}",
                speed * 100.0,
                self.controllers.len()
            );
        }
        let Ok(text) = event.json() else { return };
        for index in 0..self.controllers.len() {
            self.send_text(index, text.clone());
        }
    }

    fn publish_state(&mut self, run: &dyn Run) {
        let session = run.session();
        let catalog = match self.catalog(session) {
            Ok(Some(catalog)) => catalog,
            Ok(None) => return,
            Err(err) => {
                static LAST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
                if let Ok(mut guard) = LAST.lock()
                    && guard.as_deref() != Some(err.as_str())
                {
                    eprintln!("[emulator-gui] catalog error: {err}");
                    *guard = Some(err);
                }
                return;
            }
        };
        let Ok(mut state) = session.control_state() else {
            return;
        };
        if run.has_xp4_power_switch() {
            if let Some(existing) = state
                .inputs
                .iter_mut()
                .find(|input| input.id == POWER_SWITCH_ID)
            {
                if !existing.supported {
                    *existing = power_switch_control();
                }
            } else {
                state.inputs.push(power_switch_control());
            }
            state.positions.insert(
                POWER_SWITCH_ID.to_owned(),
                if self.power_switch_on { "ON" } else { "OFF" }.to_owned(),
            );
        }
        let powered_off = session.powered_off() || session.board.is_powered_off();
        let Ok(serialized) = (Event::State {
            powered_on: !powered_off,
            powered_off,
            inputs: state.inputs,
            positions: state.positions,
        })
        .json() else {
            return;
        };
        for index in 0..self.controllers.len() {
            if !self.controllers[index].catalog_sent {
                self.send_text(index, catalog.clone());
                self.controllers[index].catalog_sent = true;
            }
            if self.controllers[index].last_state.as_deref() != Some(&serialized) {
                self.send_text(index, serialized.clone());
                self.controllers[index].last_state = Some(serialized.clone());
            }
        }
    }

    fn receive(&mut self, run: &mut dyn Run, index: usize, bytes: &[u8]) -> Option<Event> {
        let request = match serde_json::from_slice(bytes) {
            Ok(request) => request,
            Err(error) => return Some(Event::error(None, error.to_string())),
        };
        let (serial, action, args) = match request {
            Request::Hello => {
                self.publish_state(run);
                return None;
            }
            Request::Rpc {
                serial,
                action,
                args,
            } => (serial, action, args),
        };
        let id = self.controllers[index].id.clone();
        // Input log (local): every GUI control action with guest time, as a line that can be
        // replayed into an action list. Grep run.log for "FUJIMOD gui input".
        if matches!(
            action.as_str(),
            "press" | "release" | "rotate" | "set_position" | "touch"
        ) {
            let rate = u128::from(run.ticks_per_second().max(1));
            let t_ms = u128::from(run.session().board.now()) * 1000 / rate;
            eprintln!("FUJIMOD gui input t_ms={t_ms} {action} {args}");
        }
        Some(
            command_args(args)
                .and_then(|args| self.command(run, &id, &action, args))
                .map(|value| Event::reply(serial, value))
                .unwrap_or_else(|error| {
                    eprintln!("FUJIMOD gui command failed: {action}: {error}");
                    Event::error(Some(serial), error)
                }),
        )
    }

    fn send(&mut self, index: usize, event: Event) {
        if let Ok(text) = event.json() {
            self.send_text(index, text);
        }
    }

    fn send_text(&mut self, index: usize, text: String) {
        // A controller that has gone is dropped by the next service.
        let _ =
            futures_lite::future::block_on(self.controllers[index].socket.send(text.into_bytes()));
    }

    /// One controller's command. A button is pressed while any controller
    /// holds it; a dial or switch takes the most recent position.
    fn command(
        &mut self,
        run: &mut dyn Run,
        controller: &str,
        action: &str,
        args: Value,
    ) -> Result<Value, String> {
        match action {
            "boot" => {
                let mut state = run.session().control_state()?;
                if run.has_xp4_power_switch() {
                    if let Some(existing) = state
                        .inputs
                        .iter_mut()
                        .find(|input| input.id == POWER_SWITCH_ID)
                    {
                        if !existing.supported {
                            *existing = power_switch_control();
                        }
                    } else {
                        state.inputs.push(power_switch_control());
                    }
                }
                serde_json::to_value(state.inputs).map_err(|error| error.to_string())
            }
            "press" => {
                let id = string(&args, "id")?;
                let stage = args.get("stage").and_then(Value::as_str);
                let holders = self.holds.entry(id.to_owned()).or_default();
                // A staged press (half, then full) always reaches the session.
                if holders.is_empty() || stage.is_some() {
                    self.releases.send_press(run.session_mut(), id, stage)?;
                }
                holders.insert(controller.to_owned());
                Ok(Value::Null)
            }
            "release" => {
                let id = string(&args, "id")?;
                let holders = self.holds.entry(id.to_owned()).or_default();
                holders.remove(controller);
                if holders.is_empty() {
                    self.holds.remove(id);
                    let session = run.session_mut();
                    if self
                        .releases
                        .release(id, session.board.now(), self.min_press_ticks)
                    {
                        session.contact_input(id, None, true)?;
                    }
                }
                Ok(Value::Null)
            }
            "set_position" => {
                let id = string(&args, "id")?;
                let position = string(&args, "position")?;
                if id == POWER_SWITCH_ID && run.has_xp4_power_switch() {
                    let on = match position {
                        "ON" => true,
                        "OFF" => false,
                        other => return Err(format!("unknown power_switch position '{other}'")),
                    };
                    if on && run.session().board.is_powered_off() {
                        self.restart_session(run)?;
                        return Ok(Value::Null);
                    }
                    run.set_xp4_power_switch(on)?;
                    self.power_switch_on = on;
                    return Ok(Value::Null);
                }
                self.pending_positions.remove(id);
                run.session_mut().set_position(id, position)?;
                Ok(Value::Null)
            }
            "rotate" => {
                let steps = i32::try_from(integer(&args, "steps")?)
                    .map_err(|_| "rotate steps exceed i32".to_owned())?;
                let session = run.session_mut();
                let (node, edges) = session.rotation(string(&args, "id")?, steps)?;
                session.rotate_edges(&node, edges)?;
                Ok(Value::Null)
            }
            "touch" => {
                let x = u16::try_from(integer(&args, "x")?)
                    .map_err(|_| "touch x exceeds 16 bits".to_owned())?;
                let y = u16::try_from(integer(&args, "y")?)
                    .map_err(|_| "touch y exceeds 16 bits".to_owned())?;
                let session = run.session_mut();
                let (node, script) =
                    session.touch_input(string(&args, "id")?, string(&args, "phase")?, x, y)?;
                session.touch(&node, &script)?;
                Ok(Value::Null)
            }
            "real_time" => {
                let on = args
                    .get("on")
                    .and_then(Value::as_bool)
                    .ok_or("on must be a boolean")?;
                self.real_time = on.then(|| (Instant::now(), run.session().board.now()));
                Ok(Value::Null)
            }
            "power" => {
                let on = args
                    .get("on")
                    .and_then(Value::as_bool)
                    .ok_or("on must be a boolean")?;
                if on && run.session().board.is_powered_off() {
                    self.restart_session(run)?;
                }
                Ok(Value::Null)
            }
            "power_cycle" => {
                self.restart_session(run)?;
                Ok(Value::Null)
            }
            "close" => Ok(Value::Null),
            other => Err(format!("unknown native command: {other}")),
        }
    }

    fn restart_session(&mut self, run: &mut dyn Run) -> Result<(), String> {
        let saved_positions = run
            .session()
            .control_state()
            .ok()
            .map(|state| state.positions);
        run.power_cycle()?;
        let held_back = std::mem::take(&mut self.releases).due;
        self.holds.clear();
        self.pending_releases.clear();
        self.pending_positions.clear();
        self.pace = None;
        self.real_time = None;
        self.power_switch_on = true;
        if let Some(positions) = saved_positions {
            for (id, pos) in positions {
                let let_go = held_back.iter().any(|(due, _)| *due == id);
                if id != POWER_SWITCH_ID
                    && !let_go
                    && run.session_mut().set_position(&id, &pos).is_err()
                {
                    self.pending_positions.insert(id, pos);
                }
            }
        }
        // Clear the stale pre-power-off display (e.g. "SENSOR CLEANING") immediately
        // by pushing a blank black frame while the rebooted camera initializes LCDC.
        let (output, width, height) = self
            .latest
            .as_ref()
            .map(|frame| (frame.output, frame.width, frame.height))
            .unwrap_or((0, 720, 480));
        let black = [0, 0, 0, 255].repeat((width as usize) * (height as usize));
        let blank = Frame {
            output,
            sequence: 0,
            width,
            height,
            rgba: Arc::from(black),
        };
        self.latest = Some(blank.clone());
        self.sequence += 1;
        for controller in &mut self.controllers {
            controller.last_state = None;
            if let Some(video) = &mut controller.video
                && let Ok(mut guard) = video.mailbox.0.lock()
            {
                guard.pending = Some(blank.clone());
                video.sent = self.sequence;
                video.mailbox.1.notify_one();
            }
        }
        Ok(())
    }
}

fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} must be a string"))
}

fn integer(args: &Value, key: &str) -> Result<i64, String> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{key} must be an integer"))
}

/// Screen content at a fixed bitrate: Constrained Baseline, no B-frames, and
/// keyframes only when the viewer forces them.
fn encoder() -> Result<Encoder, String> {
    Encoder::with_api_config(
        openh264::OpenH264API::from_source(),
        EncoderConfig::new()
            .profile(Profile::Baseline)
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(VIDEO_BITS_PER_SECOND))
            .max_frame_rate(FrameRate::from_hz(60.0))
            .intra_frame_period(IntraFramePeriod::from_num_frames(u32::MAX))
            .skip_frames(false),
    )
    .map_err(|error| error.to_string())
}

/// Encode one image; H.264 needs even dimensions, so an odd edge row or
/// column is left out.
fn encode(encoder: &mut Encoder, frame: &Frame) -> Result<Vec<u8>, String> {
    let (width, height) = (frame.width as usize & !1, frame.height as usize & !1);
    let stride = frame.width as usize * 4;
    let rgba: std::borrow::Cow<'_, [u8]> = if width * 4 == stride {
        std::borrow::Cow::Borrowed(&frame.rgba[..stride * height])
    } else {
        std::borrow::Cow::Owned(
            frame
                .rgba
                .chunks_exact(stride)
                .take(height)
                .flat_map(|row| &row[..width * 4])
                .copied()
                .collect(),
        )
    };
    let yuv = YUVBuffer::from_rgb_source(RgbaSliceU8::new(&rgba, (width, height)));
    let stream = encoder.encode(&yuv).map_err(|error| error.to_string())?;
    Ok(stream.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_catalog_configuration::RunEngine;
    use fujimod_emulator::board::{
        bus::{Bus, Mode},
        factory,
    };
    use fujimod_emulator_devices::parts::switch_panel::{Case, Circuit, Control, Signal, Spec};
    use fujimod_emulator_exr2_io::adc::controller::{Converter, Options};
    use fujimod_emulator_session::contact_driver as driver;
    use serde_json::json;

    #[test]
    fn a_short_press_is_held_to_the_minimum() {
        let mut releases = Releases::default();
        assert_eq!(releases.press("menu_ok_button", 1_000), None);
        assert!(!releases.release("menu_ok_button", 1_030, 100));
        assert!(releases.ready(1_099).is_empty());
        assert_eq!(releases.ready(1_100), ["menu_ok_button"]);
        assert!(releases.ready(1_200).is_empty());
    }

    #[test]
    fn a_long_press_is_released_at_once() {
        let mut releases = Releases::default();
        releases.press("q_button", 0);
        assert!(releases.release("q_button", 100, 100));
        assert!(releases.ready(u64::MAX).is_empty());
    }

    #[test]
    fn a_second_tap_lets_the_first_go_before_it() {
        let mut releases = Releases::default();
        releases.press("up_button", 0);
        assert!(!releases.release("up_button", 20, 100));
        assert_eq!(
            releases.press("up_button", 50).as_deref(),
            Some("up_button")
        );
        assert!(releases.ready(u64::MAX).is_empty());
        assert!(!releases.release("up_button", 70, 100));
        assert_eq!(releases.ready(150), ["up_button"]);
    }

    #[test]
    fn a_release_without_a_press_goes_at_once() {
        assert!(Releases::default().release("down_button", 5, 100));
    }

    /// Channel 1 reads UP, DOWN and the shutter, one at a time, as a key ladder
    /// does. Channel 2 reads Q alone.
    const LADDER: [(&str, &str, u16); 4] = [
        ("up_button", "pressed", 400),
        ("down_button", "pressed", 700),
        ("shutter_button", "half", 800),
        ("shutter_button", "full", 900),
    ];
    const RELEASED: u16 = 1023;
    const MIN_TICKS: u64 = 100;

    /// A session whose processor only counts, with the buttons connected.
    fn session() -> Session {
        let mut bus = Bus::new(Mode::Strict);
        let converter = Converter::new(Options {
            conversion_ticks: 7,
            samples: [RELEASED; 12],
        });
        let adc = bus
            .register(0xfff8a000, 0x60, Box::new(converter.unwrap()))
            .unwrap();
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors": [{"model": "cortex-r5f", "registers": [], "released": true,
                "mprofile": null, "rprofile": {"cp14_identity": 21930, "tcm": {
                    "btcm": {"bytes": 4096, "reset": 1879048193},
                    "atcm": {"bytes": 8192, "reset": 4294934529u32}}}}],
            "ram": [{"base": 0, "size": 4096}],
            "dma_mappings": [{"address": 0, "physical": 0, "size": 4096, "permissions": 3}],
            "mappings": [{"core": 0, "address": 0, "physical": 0, "size": 4096, "permissions": 7}],
            "peripherals": [], "decoders": [], "instructions_per_tick": [1, 1]
        }))
        .unwrap();
        let options = factory::Options::new(RunEngine::Unicorn);
        let board = graph.build(options, bus, None).unwrap();
        // add r0, r0, #1; b to it
        board
            .write_physical(0, &[1, 0, 0x80, 0xe2, 0xfd, 0xff, 0xff, 0xea])
            .unwrap();
        let mut session = Session {
            definition: json!({}),
            board,
            controls: None,
            contact_driver: None,
            initial_positions: BTreeMap::new(),
            resources: Default::default(),
            nodes: BTreeMap::from([("adc".into(), adc)]),
            contacts: BTreeMap::new(),
            power_cycle: None,
            window_action: None,
            recording_frames: Default::default(),
        };
        let positions = |id: &str| -> Vec<String> {
            let pressed: &[&str] = match id {
                "shutter_button" => &["released", "half", "full"],
                _ => &["released", "pressed"],
            };
            pressed.iter().map(|&position| position.into()).collect()
        };
        let ids = ["up_button", "down_button", "shutter_button", "q_button"];
        let case = |positions: Vec<String>, channel, value| Case {
            positions,
            signals: vec![Signal::Analog {
                node: "adc".into(),
                channel,
                value,
            }],
        };
        let mut ladder = vec![case(vec!["released".into(); 3], 1, RELEASED)];
        for (id, position, value) in LADDER {
            let held = ids[..3].iter().map(|key| match *key == id {
                true => position.into(),
                false => "released".into(),
            });
            ladder.push(case(held.collect(), 1, value));
        }
        let q = [("released", RELEASED), ("pressed", 21)];
        session
            .configure_controls(Spec {
                controls: ids
                    .map(|id| Control {
                        id: id.into(),
                        label: id.into(),
                        kind: "button".into(),
                        positions: positions(id),
                        initial: "released".into(),
                        unavailable: None,
                    })
                    .into(),
                circuits: vec![
                    Circuit {
                        controls: ids[..3].iter().map(|&id| id.into()).collect(),
                        cases: ladder,
                    },
                    Circuit {
                        controls: vec!["q_button".into()],
                        cases: q
                            .map(|(position, value)| case(vec![position.into()], 2, value))
                            .into(),
                    },
                ],
            })
            .unwrap();
        let pose = |position: String| driver::Pose {
            position,
            ready: vec![],
            expected: vec![],
            hold_ticks: 2,
        };
        let input = |id: &str| driver::ControlInput {
            id: id.into(),
            label: id.into(),
            kind: "button".into(),
            supported: true,
            unavailable: None,
            positions: None,
            initial: None,
            power_on_position: None,
            relative: None,
            width: None,
            height: None,
            stages: None,
        };
        session
            .configure_contact_driver(driver::Spec {
                poll_ticks: 1,
                max_phase_ticks: 1000,
                catalog: ids.map(input).into(),
                actuators: ids
                    .map(|id| driver::Actuator {
                        id: id.into(),
                        momentary: true,
                        states: positions(id).into_iter().map(pose).collect(),
                    })
                    .into(),
                interfaces: vec![],
            })
            .unwrap();
        session
    }

    /// A camera whose clock ticks once a millisecond.
    struct Camera(Session);

    impl Run for Camera {
        fn session(&self) -> &Session {
            &self.0
        }
        fn session_mut(&mut self) -> &mut Session {
            &mut self.0
        }
        fn ticks_per_second(&self) -> u64 {
            1000
        }
        fn step(&mut self) -> Result<(), String> {
            let next = self.0.board.now() + 1;
            self.0.run_window(u64::MAX, 1, None, Some(next))
        }
        fn settle(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn frames(&mut self) -> Result<Vec<Frame>, String> {
            Ok(vec![])
        }
        fn power_cycle(&mut self) -> Result<(), String> {
            self.0 = session();
            Ok(())
        }
        fn finish(self) -> Result<Value, String> {
            Ok(Value::Null)
        }
    }

    /// A camera and its window, with every change of the two channels noted
    /// as (tick, channel, level).
    struct Keys {
        camera: Camera,
        viewer: Viewer,
        levels: [u16; 2],
        changes: Vec<(u64, usize, u16)>,
    }

    impl Keys {
        fn new() -> Self {
            let viewer = Viewer {
                room: Room::loopback().unwrap(),
                joining: Vec::new(),
                usb: None,
                usb_controllers: BTreeSet::new(),
                controllers: Vec::new(),
                holds: BTreeMap::new(),
                latest: None,
                sequence: 0,
                // This camera has no firmware to look a catalog up for.
                catalog: Some(String::new()),
                pending_releases: Vec::new(),
                releases: Releases::default(),
                min_press_ticks: MIN_TICKS,
                pending_positions: BTreeMap::new(),
                pace: None,
                real_time: None,
                power_switch_on: true,
            };
            Self {
                camera: Camera(session()),
                viewer,
                levels: [RELEASED; 2],
                changes: vec![],
            }
        }

        fn command(&mut self, action: &str, args: Value) -> Result<Value, String> {
            self.viewer.command(&mut self.camera, "page", action, args)
        }

        fn try_press(&mut self, id: &str) -> Result<Value, String> {
            self.command("press", json!({ "id": id }))
        }

        fn press(&mut self, id: &str) {
            self.try_press(id).unwrap();
        }

        fn stage(&mut self, stage: &str) {
            let args = json!({"id": "shutter_button", "stage": stage});
            self.command("press", args).unwrap();
        }

        fn release(&mut self, id: &str) {
            self.command("release", json!({ "id": id })).unwrap();
        }

        fn tap(&mut self, id: &str) {
            self.press(id);
            self.release(id);
        }

        /// Turn the window's loop once for each tick.
        fn run(&mut self, ticks: u64) {
            for _ in 0..ticks {
                self.viewer.service(&mut self.camera).unwrap();
                let now = self.camera.0.board.now();
                let samples = self.camera.0.adc_samples("adc").unwrap();
                for channel in [1, 2] {
                    if self.levels[channel - 1] != samples[channel] {
                        self.levels[channel - 1] = samples[channel];
                        self.changes.push((now, channel, samples[channel]));
                    }
                }
                self.camera.step().unwrap();
            }
        }

        /// The levels of all presses in their order.
        fn pressed(&self) -> Vec<u16> {
            let levels = self.changes.iter().map(|(.., level)| *level);
            levels.filter(|level| *level != RELEASED).collect()
        }

        /// The levels channel 1 showed, and how long each pressed one lasted.
        fn ladder(&self) -> Vec<(u16, u64)> {
            let ladder: Vec<_> = self.changes.iter().filter(|(_, c, _)| *c == 1).collect();
            let ends = ladder.iter().skip(1).map(|(tick, ..)| *tick);
            ladder
                .iter()
                .zip(ends)
                .filter(|((_, _, level), _)| *level != RELEASED)
                .map(|((tick, _, level), end)| (*level, end - tick))
                .collect()
        }
    }

    #[test]
    fn a_quick_second_button_of_one_circuit_follows_the_first() {
        let mut keys = Keys::new();
        keys.tap("up_button");
        keys.run(20);
        keys.tap("down_button");
        keys.run(500);
        assert_eq!(keys.levels, [RELEASED; 2]);
        let [(up, first), (down, second)] = keys.ladder()[..] else {
            panic!("two presses: {:?}", keys.changes);
        };
        assert_eq!([up, down], [400, 700]);
        assert!((MIN_TICKS..MIN_TICKS + 10).contains(&first), "{first}");
        assert!((MIN_TICKS..MIN_TICKS + 10).contains(&second), "{second}");
    }

    #[test]
    fn quick_buttons_keep_their_order_and_their_length() {
        let mut keys = Keys::new();
        for id in ["up_button", "down_button", "down_button", "q_button"] {
            keys.tap(id);
        }
        keys.tap("up_button");
        keys.run(1000);
        assert_eq!(keys.pressed(), [400, 700, 700, 21, 400]);
        assert!(keys.ladder().iter().all(|(_, held)| *held >= MIN_TICKS));
        assert_eq!(keys.levels, [RELEASED; 2]);
        assert!(keys.viewer.releases.waiting.is_empty());
    }

    #[test]
    fn a_waiting_press_still_held_ends_with_its_release() {
        let mut keys = Keys::new();
        keys.tap("up_button");
        keys.stage("half");
        keys.stage("full");
        keys.run(400);
        assert_eq!(keys.levels[0], 900);
        keys.release("shutter_button");
        keys.run(10);
        assert_eq!(keys.levels[0], RELEASED);
    }

    #[test]
    fn a_waited_press_let_go_soon_after_it_began_lasts_the_minimum() {
        let mut keys = Keys::new();
        keys.run(200);
        keys.tap("up_button");
        keys.press("down_button");
        keys.run(120);
        assert_eq!(keys.levels[0], 700);
        keys.release("down_button");
        keys.run(200);
        let (level, held) = keys.ladder()[1];
        assert_eq!(level, 700);
        assert!((MIN_TICKS..MIN_TICKS + 10).contains(&held), "{held}");
    }

    #[test]
    fn a_page_that_closes_lets_go_of_its_waiting_press() {
        let mut keys = Keys::new();
        keys.tap("up_button");
        keys.press("down_button");
        keys.viewer.leave("page");
        keys.run(500);
        assert_eq!(keys.pressed(), [400, 700]);
        assert_eq!(keys.levels, [RELEASED; 2]);
    }

    #[test]
    fn a_restart_forgets_held_back_and_waiting_buttons() {
        let mut keys = Keys::new();
        keys.run(200);
        keys.tap("up_button");
        keys.press("down_button");
        keys.run(10);
        keys.command("power_cycle", json!({})).unwrap();
        keys.changes.clear();
        keys.run(400);
        assert!(keys.pressed().is_empty(), "{:?}", keys.changes);
        assert_eq!(keys.levels, [RELEASED; 2]);
    }

    #[test]
    fn a_waiting_press_refused_in_the_end_does_not_block_the_next() {
        let mut keys = Keys::new();
        keys.tap("up_button");
        keys.press("down_button");
        // DOWN is still held when the shutter's turn comes.
        keys.stage("half");
        keys.tap("q_button");
        keys.run(400);
        assert_eq!(keys.pressed(), [400, 700, 21]);
        assert!(keys.viewer.releases.waiting.is_empty());
    }

    #[test]
    fn buttons_of_other_circuits_do_not_wait() {
        let mut keys = Keys::new();
        keys.tap("up_button");
        keys.tap("q_button");
        keys.run(10);
        assert_eq!(keys.levels, [400, 21]);
    }

    #[test]
    fn a_press_no_release_can_clear_is_refused() {
        let mut keys = Keys::new();
        keys.press("up_button");
        let refused = keys.try_press("down_button").unwrap_err();
        assert!(refused.contains("combination"), "{refused}");
        // The same while the release of Q, on the other circuit, is held back.
        keys.tap("q_button");
        let refused = keys.try_press("down_button").unwrap_err();
        assert!(refused.contains("combination"), "{refused}");
        assert!(keys.try_press("no_such_button").is_err());
        assert!(keys.viewer.releases.waiting.is_empty());
    }
}

//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent};
use crate::transport::{Incoming, Transport};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.1".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
        }
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;
/// A playback sink consumes a borrowed PCM16 chunk; the UI owns buffering.
pub type VoiceSink = Box<dyn FnMut(&[u8])>;
const MAX_PCM_CHUNK_BYTES: usize = 48_000;

const KEEP_FRAMES: usize = 16;
const KEEP_TABLES: usize = 8;

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    table_serial: u32,
    arbiter: InputArbiter,
    in_flight: Vec<String>,
    stopped: bool,
    audio_enabled: bool,
    guide_marks: bool,
    interactive_confirm: bool,
    pending_confirm: Option<(String, Instant)>,
    voice_sink: Option<VoiceSink>,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            in_flight: Vec::new(),
            stopped: false,
            audio_enabled: false,
            guide_marks: false,
            interactive_confirm: false,
            pending_confirm: None,
            voice_sink: None,
            monitor: None,
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
        }
    }

    /// Enable read-only legacy Guide marks for a native full-display renderer.
    pub fn enable_guide_marks(&mut self) -> Result<(), String> {
        if self.cfg.mode != Mode::Guide || self.cfg.scope.binding().is_some() || self.session.is_some() {
            return Err("guide marks require a new full-display Guide session".into());
        }
        self.guide_marks = true;
        Ok(())
    }

    /// Interactive confirmations are opt-in for the native acting UI only.
    pub fn enable_interactive_confirm(&mut self) -> Result<(), String> {
        if self.session.is_some() || !matches!(self.cfg.mode, Mode::Background | Mode::Drive) {
            return Err("interactive confirmation requires a new acting session".into());
        }
        self.interactive_confirm = true;
        Ok(())
    }

    fn send_confirmation(&mut self, confirm_id: String, approved: bool) -> Result<(), String> {
        self.send(ev::CONFIRM_REPLY, &ConfirmReply { confirm_id, approved })
    }

    pub fn answer_confirmation(&mut self, id: &str, approved: bool) -> Result<(), String> {
        let Some((pending, deadline)) = self.pending_confirm.as_ref() else {
            return Ok(());
        };
        if pending != id {
            return Ok(());
        }
        let approved = approved && Instant::now() < *deadline && self.require_active().is_ok();
        let (pending, _) = self.pending_confirm.take().expect("matched pending confirmation");
        self.send_confirmation(pending, approved)
    }

    fn expire_confirmation(&mut self) -> Result<(), String> {
        if self
            .pending_confirm
            .as_ref()
            .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
        {
            let (id, _) = self.pending_confirm.take().expect("expired confirmation");
            self.send_confirmation(id, false)?;
        }
        Ok(())
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        if self.guide_marks && self.cfg.mode == Mode::Guide {
            capabilities.push("draw.windows".into());
        }
        let create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays: self.b.capture.displays(),
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
        };
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(BrainEvent::SessionCreated(c)) = self.pump(deadline - Instant::now())? {
                return Ok(c);
            }
        }
        Err("no session.created from the brain".into())
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.require_active()?;
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    fn require_active(&self) -> Result<(), String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Err("session stopped".into());
        }
        if self.session.is_none() {
            return Err("session not started".into());
        }
        Ok(())
    }

    /// The desktop calls this only after explicit user audio consent.
    /// No microphone or playback device is opened by the shared core.
    /// Revocation stops this session; use a fresh session to record again.
    pub fn enable_audio(&mut self, sink: Option<VoiceSink>) -> Result<(), String> {
        self.require_active()?;
        self.audio_enabled = true;
        self.voice_sink = sink;
        Ok(())
    }

    fn require_audio(&self) -> Result<(), String> {
        self.require_active()?;
        if !self.audio_enabled {
            return Err("audio needs user consent".into());
        }
        Ok(())
    }

    /// Send a nonempty, at most one-second PCM16 LE mono 24 kHz chunk.
    /// The capture adapter owns resampling and the sequence counter.
    pub fn send_audio(&mut self, seq: u32, pcm: &[u8]) -> Result<(), String> {
        self.require_audio()?;
        if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > MAX_PCM_CHUNK_BYTES {
            return Err("invalid PCM16 audio chunk".into());
        }
        self.t
            .send_binary(media::encode(MediaKind::AudioIn, self.now(), seq, pcm))
    }

    pub fn end_audio(&mut self, pointer: Option<Point>) -> Result<(), String> {
        self.require_audio()?;
        let data = match pointer {
            Some(p) if p.x.is_finite() && p.y.is_finite() => json!({ "pointer": p }),
            Some(_) => return Err("invalid pointer".into()),
            None => json!({}),
        };
        self.send(ev::INPUT_AUDIO_END, &data)
    }

    pub fn start_live(&mut self, provider: Option<&str>, speak: bool) -> Result<(), String> {
        self.require_audio()?;
        let data = match provider {
            Some(p) => json!({ "provider": p, "speak": speak }),
            None => json!({ "speak": speak }),
        };
        self.send(ev::LIVE_START, &data)
    }

    pub fn stop_live(&mut self) -> Result<(), String> {
        self.require_active()?;
        self.send(ev::LIVE_STOP, &json!({}))
    }

    /// Permanent local stop (also used by a desktop Stop button). Release
    /// inputs and disable media before attempting network notification.
    /// The caller must stop OS audio and discard its playback queue as well.
    pub fn stop(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        self.pending_confirm = None;
        self.audio_enabled = false;
        self.voice_sink = None;
        let released = self.release_input();
        if self.session.is_some() {
            let nack = InputNack {
                scope: NackScope::Escape,
                cmd_ids: self.in_flight.clone(),
                released,
            };
            self.send(ev::INPUT_NACK, &nack)?;
        }
        Ok(())
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        }
        Ok(true)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size)?;
        let (elements, truncated) = privacy::element_table(&tree, target, size);
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        self.expire_confirmation()?;
        let text = match self.t.recv(timeout)? {
            None => return Ok(None),
            Some(Incoming::Binary(bytes)) => {
                if self.audio_enabled && !self.stopped && self.guard.tripped().is_none() {
                    let (kind, _, _, pcm) = media::decode(&bytes)?;
                    if kind != MediaKind::VoiceOut || pcm.is_empty() || pcm.len() % 2 != 0 {
                        return Err("invalid incoming voice frame".into());
                    }
                    if let Some(sink) = self.voice_sink.as_mut() {
                        sink(pcm);
                    }
                }
                return Ok(None);
            }
            Some(Incoming::Closed) => return Err("brain closed the session".into()),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        if let BrainEvent::ConfirmRequest(request) = &event {
            if !self
                .pending_confirm
                .as_ref()
                .is_some_and(|(id, _)| id == &request.confirm_id)
            {
                return Ok(None);
            }
        }
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => self.labels.push(l.label.clone()),
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                let mut results: Vec<CommandResult> = Vec::new();
                for (i, cmd) in c.cmds.iter().enumerate() {
                    // In flight: this command and the ones after it.
                    self.in_flight = c.cmds[i..].iter().map(|c| c.cmd_id.clone()).collect();
                    // The user moves first: a takeover or Esc twice since the
                    // last command NACKs the rest, which then never run.
                    if self.poll_user()? != Decision::Ignore {
                        let at = self.now();
                        results.extend(c.cmds[i..].iter().map(|c| CommandResult {
                            cmd_id: c.cmd_id.clone(),
                            ok: false,
                            at,
                            error: Some("bad_command: interrupted by the user".into()),
                            observed: None,
                        }));
                        break;
                    }
                    results.push(self.execute(cmd));
                }
                self.in_flight.clear();
                self.results.extend(results.iter().cloned());
                self.send(ev::COMMAND_RESULTS, &CommandResults { results })?;
            }
            BrainEvent::ConfirmRequest(r) => {
                if self.interactive_confirm
                    && self.require_active().is_ok()
                    && self.pending_confirm.is_none()
                    && r.countdown_s.is_finite()
                    && r.countdown_s > 0.0
                    && !r.confirm_id.is_empty()
                    && r.confirm_id.len() <= 128
                    && r.summary.len() <= 4096
                {
                    let deadline = Instant::now() + Duration::from_secs_f64(r.countdown_s.min(55.0));
                    self.pending_confirm = Some((r.confirm_id.clone(), deadline));
                } else {
                    let approved =
                        !self.interactive_confirm && self.cfg.confirm == ConfirmPolicy::Approve && !self.stopped;
                    self.send_confirmation(r.confirm_id.clone(), approved)?;
                }
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let binding = if self.require_active().is_ok() {
                    self.binding()
                } else {
                    None
                };
                let (elements, frame) = match (binding, self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                    },
                )?;
            }
            BrainEvent::TaskUpdated(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if self.session.is_none() {
            return Err("bad_command: session not started".into());
        }
        if self.guard.tripped().is_some() {
            return Err("bad_command: capture scope invalidated".into());
        }
        if self.pending_confirm.is_some() {
            return Err("waiting for user confirmation".into());
        }
        if self.guide_marks && self.cfg.mode == Mode::Guide {
            if c.mode.is_some_and(|mode| mode != Mode::Guide) {
                return Err("guide mode mismatch".into());
            }
            let mapping = c
                .frame_seq
                .or(c.seq)
                .and_then(|seq| self.frames.iter().find(|(s, _)| *s == seq).map(|(_, m)| *m));
            match crate::guide::mark(&c.line, mapping)? {
                Some(crate::guide::Mark::Clear) => return Ok(json!({"via":"guide-preview","guide_clear":true})),
                Some(mark) => return Ok(json!({"via":"guide-preview","guide_mark":mark})),
                None => {}
            }
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                Err(e)
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`). Dry-run plans it; the clients
    /// have no launcher yet, so acting says so instead of acknowledging it.
    fn open(&self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        Err("bad_command: this client cannot open apps or folders yet".into())
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.binding().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.in_flight.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stop()?;
                return Ok(d);
            }
        };
        let released = self.release_input();
        let nack = InputNack {
            scope,
            cmd_ids: self.in_flight.clone(),
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
        };
        self.send(ev::CLIENT_STATE, &state)
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

#[cfg(test)]
mod interactive_confirmation_tests {
    use super::*;
    use crate::fakes;
    use crate::transport::mem_pair;

    #[test]
    fn approval_matches_pending_id_and_expires() {
        let (transport, mut peer) = mem_pair();
        let (backends, _) = fakes::backends(None);
        let mut cfg = ClientConfig::new("test");
        cfg.mode = Mode::Background;
        let mut client = Client::new(cfg, transport, backends);
        client.enable_interactive_confirm().unwrap();
        client.session = Some("test".into());
        let request = |id: &str| {
            BrainEvent::ConfirmRequest(ConfirmRequest {
                confirm_id: id.into(),
                cmd_id: None,
                summary: "Test approval".into(),
                countdown_s: 60.0,
            })
        };
        client.handle(&request("first")).unwrap();
        client.answer_confirmation("wrong", true).unwrap();
        assert!(client.pending_confirm.is_some());
        assert!(peer.recv(Duration::from_millis(1)).unwrap().is_none());
        client.answer_confirmation("first", true).unwrap();
        let Some(Incoming::Text(reply)) = peer.recv(Duration::from_millis(100)).unwrap() else {
            panic!("missing confirmation reply");
        };
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["data"]["confirm_id"], "first");
        assert_eq!(reply["data"]["approved"], true);
        client.answer_confirmation("first", true).unwrap();
        assert!(peer.recv(Duration::from_millis(1)).unwrap().is_none());

        client.handle(&request("second")).unwrap();
        client.pending_confirm.as_mut().unwrap().1 = Instant::now() - Duration::from_secs(1);
        client.answer_confirmation("second", true).unwrap();
        let Some(Incoming::Text(reply)) = peer.recv(Duration::from_millis(100)).unwrap() else {
            panic!("missing expired reply");
        };
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["data"]["approved"], false);
        client.handle(&request("third")).unwrap();
        client.stop().unwrap();
        assert!(client.pending_confirm.is_none());
        client.answer_confirmation("third", true).unwrap();
        assert!(matches!(
            peer.recv(Duration::from_millis(100)).unwrap(),
            Some(Incoming::Text(_))
        ));
        assert!(peer.recv(Duration::from_millis(1)).unwrap().is_none());
    }
}

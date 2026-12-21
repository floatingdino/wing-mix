//! Setup feedback commands of the daemon (M075): `setup_compute`, `setup_get`, `setup_dismiss`, `setup_apply`,
//! `setup_separate`; M079: `setup_roles`, `setup_set_role` (per-strip role overrides); M081: `setup_show` (the
//! show's songs so far, aggregated) and `setup_apply` with `show`. A child of [`super`] so it can use the engine thread's private state; the measuring itself is
//! [`crate::setup`].
//!
//! `setup_compute` arms a bounded per-strip audio ring in the analysis thread ([`Meters::arm_capture`]), a job
//! thread waits until it holds the requested seconds, measures every non-silent strip (the slow part) and hands
//! the captures back; the engine thread then assembles the report (console state + remit + the reference's stems).
//! Nothing here runs on an audio thread.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{channel, Receiver, Sender, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use mix_actuator::Job as ActJob;
use mix_core::ids::StripId;
use mix_engine::setup::{Actuation, CaptureTap, ChannelCapture, SetupConfig};
use serde_json::{json, Value};

use super::{err, Daemon};
use crate::analysis::lock;
use crate::setup::{self, Computed, DismissStore, RoleOverrideStore};
use crate::status::unix_now;

type Reply = SyncSender<Result<Value, String>>;

enum SetupMsg {
    Progress(String, f64),
    Done(Result<(Vec<ChannelCapture>, Vec<String>), String>),
}

struct SetupJob {
    stage: String,
    progress: f64,
    rx: Receiver<SetupMsg>,
    waiters: Vec<Reply>,
    /// Target generation the capture was started against.
    gen: u64,
}

/// The daemon's setup feedback state.
pub(super) struct SetupCtl {
    job: Option<SetupJob>,
    last: Option<Computed>,
    /// Target generation of `last` (a new reference makes it stale).
    last_gen: u64,
    error: Option<String>,
    dismissed: DismissStore,
    /// M079: the user's role overrides per console + scene.
    roles: RoleOverrideStore,
    /// The captures behind `last` (summaries only, no audio): a role override that keeps the measurement's
    /// instrument re-assembles the report from them at once.
    captures: Vec<ChannelCapture>,
    /// A role override since `last` needs a new measurement (`setup_compute`) to take effect.
    roles_stale: bool,
    /// M081: every song measured so far in this show (latest capture per reference label), for `setup_show`.
    show: Vec<ShowEntry>,
    /// Console + scene key the show's songs were measured on (another console starts a new show).
    show_key: Option<String>,
}

/// One song of the daemon's show (M081): the reference it was compared with and the channels as measured.
struct ShowEntry {
    label: String,
    stems: Option<mix_core::StemTargets>,
    captures: Vec<ChannelCapture>,
    notes: Vec<String>,
    computed_unix: f64,
}

/// Most songs kept in a show (the oldest is dropped).
const MAX_SHOW_SONGS: usize = 40;

impl SetupCtl {
    pub(super) fn new(state_dir: &std::path::Path) -> Self {
        SetupCtl {
            job: None,
            last: None,
            last_gen: 0,
            error: None,
            dismissed: DismissStore::load(state_dir),
            roles: RoleOverrideStore::load(state_dir),
            captures: Vec::new(),
            roles_stale: false,
            show: Vec::new(),
            show_key: None,
        }
    }
}

impl Daemon {
    fn setup_key(&self) -> String {
        self.console
            .as_ref()
            .map_or_else(|| "none".into(), |c| c.role_key())
    }

    fn setup_dismissed(&self) -> BTreeSet<String> {
        self.setup.dismissed.get(&self.setup_key())
    }

    /// Start the capture + measure job.
    pub(super) fn setup_compute(
        &mut self,
        capture_s: Option<f64>,
        tempo_bpm: Option<f32>,
        wait: bool,
        reply: &Reply,
    ) -> Option<Result<Value, String>> {
        let started = (|| -> Result<Value, String> {
            if self.setup.job.is_some() {
                return Err("a setup capture is already running".into());
            }
            let console = self.console.as_ref().ok_or("connect a console first")?;
            let input = self.input.as_ref().ok_or("select an input first")?;
            let secs = capture_s.unwrap_or(setup::DEFAULT_CAPTURE_S);
            if !(setup::MIN_CAPTURE_S..=crate::analysis::MAX_CAPTURE_S).contains(&secs) {
                return Err(format!(
                    "capture_s must be within {}..{}",
                    setup::MIN_CAPTURE_S,
                    crate::analysis::MAX_CAPTURE_S
                ));
            }
            let meters = input.analysis.meters.clone();
            let sr = {
                let mut m = lock(&meters);
                if m.strip_ids().is_empty() {
                    return Err(
                        "no strip taps: select an input with input.N taps (the setup report measures each \
                         channel on its own)"
                            .into(),
                    );
                }
                m.arm_capture(secs);
                m.sample_rate
            };
            let names: BTreeMap<StripId, String> = console
                .surface
                .topology()
                .map(|t| t.strips.into_iter().map(|s| (s.id, s.name)).collect())
                .unwrap_or_default();
            let (tx, rx) = channel();
            let kb = self.kb;
            let overrides = self.setup.roles.get(&self.setup_key());
            std::thread::Builder::new()
                .name("mixd-setup".into())
                .spawn(move || run_job(meters, kb, names, overrides, sr, secs, tempo_bpm, tx))
                .map_err(err)?;
            self.setup.job = Some(SetupJob {
                stage: "capturing".into(),
                progress: 0.0,
                rx,
                waiters: Vec::new(),
                gen: self.target_gen,
            });
            self.setup.error = None;
            self.emit(
                "daemon",
                &json!({"type": "setup_started", "capture_s": secs}),
            );
            Ok(json!({"started": true, "capture_s": secs}))
        })();
        match (started, &mut self.setup.job) {
            (Ok(_), Some(j)) if wait => {
                j.waiters.push(reply.clone());
                None
            }
            (r, _) => Some(r),
        }
    }

    /// Engine thread poll: job progress and completion.
    pub(super) fn poll_setup(&mut self) {
        let Some(j) = &mut self.setup.job else { return };
        let mut done = None;
        let mut progress = None;
        loop {
            match j.rx.try_recv() {
                Ok(SetupMsg::Progress(stage, p)) => {
                    j.stage = stage.clone();
                    j.progress = p;
                    progress = Some((stage, p));
                }
                Ok(SetupMsg::Done(r)) => {
                    done = Some(r);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err("setup job thread died".into()));
                    break;
                }
            }
        }
        if let Some((stage, p)) = progress {
            self.emit(
                "daemon",
                &json!({"type": "setup_progress", "stage": stage, "progress": p}),
            );
        }
        let Some(res) = done else { return };
        let job = self.setup.job.take().expect("job");
        let result = res.and_then(|(caps, notes)| self.setup_finish(caps, notes, job.gen));
        let reply = match result {
            Ok(()) => {
                let c = self.setup.last.as_ref().expect("computed");
                self.emit(
                    "daemon",
                    &json!({"type": "setup_done", "depth": c.report.depth,
                        "counts": setup::counts(&c.report, &self.setup_dismissed())}),
                );
                Ok(self.setup_report_value())
            }
            Err(e) => {
                self.setup.error = Some(e.clone());
                self.last_error = Some(format!("setup: {e}"));
                self.emit("daemon", &json!({"type": "setup_failed", "error": e}));
                Err(e)
            }
        };
        for w in job.waiters {
            let _ = w.send(reply.clone());
        }
    }

    fn setup_finish(
        &mut self,
        caps: Vec<ChannelCapture>,
        notes: Vec<String>,
        gen: u64,
    ) -> Result<(), String> {
        let console = self.console.as_ref().ok_or("console disconnected")?;
        let roles = self.roles.roles(&console.role_key());
        let reference = self.target.as_ref().and_then(|t| t.profile.stems.clone());
        let cfg = SetupConfig {
            scrutiny: self.scrutiny as f32,
            ..Default::default()
        };
        let report = setup::assemble(
            self.kb,
            reference.as_ref(),
            &caps,
            &*console.surface,
            &self.policy,
            &roles,
            &cfg,
        )?;
        let label = self
            .target
            .as_ref()
            .map_or_else(|| "no reference".to_string(), |t| t.label.clone());
        let key = self.setup_key();
        if self.setup.show_key.as_deref() != Some(key.as_str()) {
            self.setup.show.clear();
            self.setup.show_key = Some(key);
        }
        self.setup.show.retain(|e| e.label != label);
        self.setup.show.push(ShowEntry {
            label,
            stems: reference.clone(),
            captures: caps.clone(),
            notes: notes.clone(),
            computed_unix: unix_now(),
        });
        if self.setup.show.len() > MAX_SHOW_SONGS {
            self.setup.show.remove(0);
        }
        self.setup.last = Some(Computed {
            report,
            computed_unix: unix_now(),
            reference: self.target.as_ref().map(|t| t.label.clone()),
            measured: setup::measured_roles(&caps),
            notes,
            applied: BTreeSet::new(),
        });
        self.setup.captures = caps;
        self.setup.roles_stale = false;
        self.setup.last_gen = gen;
        Ok(())
    }

    /// The show report over the stored songs (`None` without songs): roles decided over the show
    /// ([`setup::show_roles`]), then [`setup::assemble_show`].
    fn setup_show_computed(&self) -> Result<Option<setup::ShowComputed>, String> {
        if self.setup.show.is_empty() {
            return Ok(None);
        }
        let console = self.console.as_ref().ok_or("connect a console first")?;
        let roles = self.roles.roles(&console.role_key());
        let mut caps: Vec<Vec<ChannelCapture>> =
            self.setup.show.iter().map(|e| e.captures.clone()).collect();
        setup::show_roles(self.kb, &mut caps, &self.setup.roles.get(&self.setup_key()));
        let list: Vec<(String, Option<&mix_core::StemTargets>, &[ChannelCapture])> = self
            .setup
            .show
            .iter()
            .zip(&caps)
            .map(|(e, c)| (e.label.clone(), e.stems.as_ref(), c.as_slice()))
            .collect();
        let cfg = SetupConfig {
            scrutiny: self.scrutiny as f32,
            ..Default::default()
        };
        let show = setup::assemble_show(
            self.kb,
            &list,
            &*console.surface,
            &self.policy,
            &roles,
            &cfg,
        )?;
        Ok(Some(setup::ShowComputed {
            show,
            computed_unix: unix_now(),
            songs: self
                .setup
                .show
                .iter()
                .zip(&caps)
                .map(|(e, c)| (e.label.clone(), setup::measured_roles(c), e.notes.clone()))
                .collect(),
            applied: self
                .setup
                .last
                .as_ref()
                .map(|l| l.applied.clone())
                .unwrap_or_default(),
        }))
    }

    /// `setup_show` (M081): the songs measured so far in this show and the show's report over them. `clear`
    /// forgets every song first, `remove` one song (by its reference label).
    pub(super) fn setup_show(
        &mut self,
        clear: bool,
        remove: Option<&str>,
    ) -> Result<Value, String> {
        if clear {
            self.setup.show.clear();
        }
        if let Some(l) = remove {
            let n = self.setup.show.len();
            self.setup.show.retain(|e| e.label != l);
            if self.setup.show.len() == n {
                return Err(format!("no song `{l}` in the show"));
            }
        }
        let songs: Vec<Value> = self
            .setup
            .show
            .iter()
            .map(|e| {
                json!({"label": e.label, "computed_unix": e.computed_unix, "channels": e.captures.len(),
                    "stems": e.stems.is_some()})
            })
            .collect();
        let report = self
            .setup_show_computed()?
            .map(|c| setup::show_json(&c, &self.setup_dismissed()));
        Ok(json!({"key": self.setup.show_key, "songs": songs, "report": report}))
    }

    /// `setup_roles`: the roles of the last measurement and the stored overrides.
    pub(super) fn setup_roles(&self) -> Result<Value, String> {
        let key = self.setup_key();
        let overrides: BTreeMap<String, &str> = self
            .setup
            .roles
            .get(&key)
            .into_iter()
            .map(|(s, r)| (s.to_string(), r.id()))
            .collect();
        Ok(json!({
            "key": key,
            "overrides": overrides,
            "measured": setup::measured_roles(&self.setup.captures),
            "roles_stale": self.setup.roles_stale,
            "role_ids": mix_sources::SourceType::ALL.map(|t| t.id()),
            "confident_at": mix_sources::ROLE_CONFIDENT,
        }))
    }

    /// `setup_set_role`: store (or clear) a strip's role override. When the strip is in the last report and the
    /// new role measures the same way (same `mix_setup` instrument, or lead ↔ backing vocal) the report is
    /// re-assembled now; otherwise it applies at the next `setup_compute` (`applies: "next_compute"`). Other
    /// channels' lead/backing split is decided again at the next measurement.
    pub(super) fn setup_set_role(
        &mut self,
        strip: &str,
        role: Option<&str>,
    ) -> Result<Value, String> {
        let id = StripId::parse(strip).ok_or_else(|| format!("bad strip id `{strip}`"))?;
        if self.console.is_none() {
            return Err("connect a console first".into());
        }
        let role = setup::parse_role(role)?;
        let key = self.setup_key();
        let previous = self.setup.roles.set(&key, &id, role);
        let mut applies = "next_compute";
        if let Some(pos) = self.setup.captures.iter().position(|c| c.strip == id) {
            let c = &self.setup.captures[pos];
            let old = c.source.clone().unwrap_or_else(|| c.name.clone());
            match role {
                Some(r) if setup::measures_same(&old, r.id()) => {
                    let c = &mut self.setup.captures[pos];
                    c.source = Some(r.id().to_string());
                    c.role_confidence = Some(1.0);
                    c.role_overridden = true;
                    c.role_notes.clear();
                    let caps = std::mem::take(&mut self.setup.captures);
                    let notes = self
                        .setup
                        .last
                        .as_ref()
                        .map(|l| l.notes.clone())
                        .unwrap_or_default();
                    let gen = self.setup.last_gen;
                    let applied = self.setup.last.as_ref().map(|l| l.applied.clone());
                    self.setup_finish(caps, notes, gen)?;
                    if let (Some(a), Some(l)) = (applied, self.setup.last.as_mut()) {
                        l.applied = a;
                    }
                    applies = "now";
                }
                _ => self.setup.roles_stale = true,
            }
        }
        self.emit(
            "daemon",
            &json!({"type": "setup_role_set", "strip": id, "role": role.map(|r| r.id()),
                "applies": applies}),
        );
        Ok(json!({
            "key": key,
            "strip": id,
            "role": role.map(|r| r.id()),
            "previous": previous.map(|r| r.id()),
            "applies": applies,
        }))
    }

    fn setup_report_value(&self) -> Value {
        match &self.setup.last {
            Some(c) => setup::report_json(c, &self.setup_dismissed()),
            None => Value::Null,
        }
    }

    fn setup_state(&self) -> &'static str {
        match (&self.setup.job, &self.setup.error, &self.setup.last) {
            (Some(_), _, _) => "running",
            (None, Some(_), _) => "failed",
            (None, None, Some(_)) => "done",
            _ => "idle",
        }
    }

    /// `{state, stage, progress, error, stale, stems, report}`.
    pub(super) fn setup_get(&self) -> Result<Value, String> {
        let (stage, progress) = self
            .setup
            .job
            .as_ref()
            .map_or((Value::Null, Value::Null), |j| {
                (json!(j.stage), json!(j.progress))
            });
        Ok(json!({
            "state": self.setup_state(),
            "stage": stage,
            "progress": progress,
            "error": self.setup.error,
            "stale": self.setup.last.is_some() && self.setup.last_gen != self.target_gen,
            "roles_stale": self.setup.roles_stale,
            "target": self.target.as_ref().map(|t| json!({"kind": t.kind, "label": t.label})),
            "stems": setup::stems_info(&self.cfg.state_dir),
            "stem_tree": self.target.as_ref().and_then(|t| t.profile.stems.as_ref()).map(setup::stem_tree),
            "report": self.setup_report_value(),
        }))
    }

    /// The `setup` block of status.json.
    pub(super) fn setup_status(&self) -> Value {
        let (stage, progress) = self
            .setup
            .job
            .as_ref()
            .map_or((Value::Null, Value::Null), |j| {
                (json!(j.stage), json!(j.progress))
            });
        json!({
            "state": self.setup_state(),
            "stage": stage,
            "progress": progress,
            "error": self.setup.error,
            "depth": self.setup.last.as_ref().map(|c| c.report.depth),
            "counts": self.setup.last.as_ref().map(|c| setup::counts(&c.report, &self.setup_dismissed())),
            "computed_unix": self.setup.last.as_ref().map(|c| c.computed_unix),
            "stale": self.setup.last.is_some() && self.setup.last_gen != self.target_gen,
            "stems": setup::stems_info(&self.cfg.state_dir),
        })
    }

    pub(super) fn setup_dismiss(&mut self, id: &str, dismissed: bool) -> Result<Value, String> {
        if self
            .setup
            .last
            .as_ref()
            .is_none_or(|c| c.report.item(id).is_none())
        {
            return Err(format!("no setup item `{id}` in the current report"));
        }
        let key = self.setup_key();
        self.setup.dismissed.set(&key, id, dismissed);
        self.emit(
            "daemon",
            &json!({"type": "setup_dismissed", "id": id, "dismissed": dismissed}),
        );
        let counts = self
            .setup
            .last
            .as_ref()
            .map(|c| setup::counts(&c.report, &self.setup_dismissed()));
        Ok(json!({"id": id, "dismissed": dismissed, "counts": counts}))
    }

    /// Apply actuatable items. While autopilot runs the items are queued into the controller (closed loop: ramps,
    /// verification, keep/revert); otherwise (observe, suggest, loop stopped) each item is one actuator move,
    /// through the same remit + safety gate, ramps, journal and `undo`, because the click is the consent.
    pub(super) fn setup_apply(
        &mut self,
        ids: Vec<String>,
        confirm: bool,
        show: bool,
    ) -> Result<Value, String> {
        // M081: `show` applies the show report's items (same ids, show-level values)
        let report = if show {
            self.setup_show_computed()?
                .ok_or("no songs in the show: run setup_compute first")?
                .show
                .report
        } else {
            self.setup
                .last
                .as_ref()
                .ok_or("no setup report: run setup_compute first")?
                .report
                .clone()
        };
        if ids.is_empty() {
            return Err("no ids".into());
        }
        let mut skipped = Vec::new();
        let mut chosen: Vec<String> = Vec::new();
        for id in &ids {
            match report.item(id).map(|i| &i.actuation) {
                None => skipped.push(json!({"id": id, "reason": "not in the current report"})),
                Some(Actuation::Advisory { reason }) => {
                    skipped.push(json!({"id": id, "reason": format!("advisory: {reason}")}))
                }
                Some(Actuation::Actuatable { .. }) => chosen.push(id.clone()),
            }
        }
        let refs: Vec<&str> = chosen.iter().map(String::as_str).collect();
        let console = self.console.as_ref().ok_or("console disconnected")?;
        let roles = self.roles.roles(&console.role_key());
        let moves = setup::apply_moves(&report, &refs, &*console.surface, &self.policy, &roles)?;
        if moves.is_empty() {
            return Err(format!(
                "nothing to apply: {}",
                if skipped.is_empty() {
                    "no actuatable item".into()
                } else {
                    skipped
                        .iter()
                        .filter_map(|s| s["reason"].as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                }
            ));
        }
        let mut needs: BTreeSet<String> = BTreeSet::new();
        for m in &moves {
            needs.extend(m.needs_confirmation.iter().cloned());
        }
        if !needs.is_empty() && !confirm {
            return Ok(json!({
                "queued": [],
                "applied": false,
                "needs_confirmation": needs,
                "skipped": skipped,
                "note": "these items need a remit confirmation: repeat with confirm=true",
            }));
        }
        let autopilot_loop = self.mode == mix_engine::control::Mode::Autopilot
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.running && s.ctl.is_some());
        let mut jobs = Vec::new();
        let path = if autopilot_loop {
            let s = self.session.as_mut().expect("session");
            for k in &needs {
                s.actuator.confirm(k.clone());
                if let Some(c) = &mut s.ctl {
                    let mut exec = super::Exec(s.actuator.clone());
                    c.ctl.confirm(k, &mut exec);
                }
            }
            if let Some(c) = &mut s.ctl {
                c.ctl.queue_setup(moves.clone());
            }
            "closed_loop"
        } else {
            let o = super::StartOptions::default();
            self.open_session(&o)?;
            let s = self.session.as_mut().ok_or("no session")?;
            for k in &needs {
                s.actuator.confirm(k.clone());
            }
            for m in &moves {
                jobs.push(json!({
                    "id": m.problem,
                    "job": s.actuator.submit(ActJob::Move(m.action.clone())),
                }));
            }
            "direct"
        };
        let mut queued: Vec<String> = Vec::new();
        for m in &moves {
            if !queued.contains(&m.problem) {
                queued.push(m.problem.clone());
            }
        }
        if let Some(c) = &mut self.setup.last {
            c.applied.extend(queued.iter().cloned());
        }
        self.emit(
            "daemon",
            &json!({"type": "setup_applied", "ids": queued, "path": path}),
        );
        let note = match (path, self.mode) {
            ("closed_loop", _) => "queued into the autopilot loop: applied at the next plan, kept unless the mix measurably worsens",
            _ => "applied as actuator moves (ramped, journaled; `undo` reverts the last one)",
        };
        Ok(json!({
            "queued": queued,
            "applied": true,
            "path": path,
            "jobs": jobs,
            "mode": self.mode,
            "skipped": skipped,
            "note": note,
        }))
    }

    /// "Separate finely": reload the current reference file with stems, or explain the install.
    pub(super) fn setup_separate(
        &mut self,
        wait: bool,
        reply: &Reply,
    ) -> Option<Result<Value, String>> {
        let info = setup::stems_info(&self.cfg.state_dir);
        if info["installed"] != true {
            return Some(Err(format!(
                "stem separation is not installed. {} Run `{}` in the repository, then try again.",
                info["hint"].as_str().unwrap_or(""),
                setup::FINE_INSTALL
            )));
        }
        let Some(path) = self
            .target
            .as_ref()
            .filter(|t| t.kind == "reference")
            .and_then(|t| t.info["path"].as_str().map(str::to_owned))
        else {
            return Some(Err(
                "load a reference audio file first (a saved profile or a description has no audio to separate)"
                    .into(),
            ));
        };
        let fine = info["fine"] == true;
        let r = super::LoadReference {
            path,
            section: self
                .target
                .as_ref()
                .and_then(|t| t.info["section"].as_u64().map(|x| x as usize)),
            stems: true,
            wait,
        };
        let res = self.load_reference(r).map(|mut v| {
            v["fine"] = json!(fine);
            if !fine {
                v["note"] = json!(
                    "only the coarse profile is installed: drums/vocals are not split further"
                );
            }
            v
        });
        self.deferred(res, wait, reply)
    }
}

/// Job thread: wait for the strip rings to fill, then measure.
#[allow(clippy::too_many_arguments)]
fn run_job(
    meters: std::sync::Arc<std::sync::Mutex<crate::analysis::Meters>>,
    kb: &'static mix_knowledge::KnowledgeBase,
    names: BTreeMap<StripId, String>,
    overrides: setup::RoleOverrides,
    sr: u32,
    secs: f64,
    tempo: Option<f32>,
    tx: Sender<SetupMsg>,
) {
    let t0 = Instant::now();
    let give_up = Duration::from_secs_f64(secs * 4.0 + 15.0);
    let mut last_fill = 0.0;
    let mut last_change = Instant::now();
    let filled = loop {
        let f = lock(&meters).capture_filled_s().unwrap_or(0.0);
        let _ = tx.send(SetupMsg::Progress(
            "capturing".into(),
            0.6 * (f / secs).min(1.0),
        ));
        if f >= secs {
            break f;
        }
        if f > last_fill + 0.01 {
            last_fill = f;
            last_change = Instant::now();
        }
        let stalled = last_change.elapsed() > Duration::from_secs(3);
        if (stalled || t0.elapsed() > give_up) && f >= setup::MIN_CAPTURE_S {
            break f;
        }
        if stalled || t0.elapsed() > give_up {
            lock(&meters).disarm_capture();
            let _ = tx.send(SetupMsg::Done(Err(format!(
                "the input delivered only {f:.1} s of strip audio (need {} s): is it playing?",
                setup::MIN_CAPTURE_S
            ))));
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let _ = filled;
    let audio = {
        let mut m = lock(&meters);
        let a = m.take_capture();
        m.disarm_capture();
        a
    };
    let (caps, notes) = setup::measure(
        kb,
        &audio,
        &names,
        sr,
        CaptureTap::Processed,
        tempo,
        &overrides,
        |p| {
            let _ = tx.send(SetupMsg::Progress("measuring".into(), 0.6 + 0.4 * p));
        },
    );
    let res = if caps.is_empty() {
        Err(format!("no strip had usable audio. {}", notes.join("; ")))
    } else {
        Ok((caps, notes))
    };
    let _ = tx.send(SetupMsg::Done(res));
}

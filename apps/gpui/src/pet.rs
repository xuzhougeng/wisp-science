//! The pet's animation: which row of the sprite sheet it plays for what
//! the conversation is doing, and which frame it is on.
//!
//! The sheet is 8 columns by 11 rows. A row is a mood; some play once and
//! give way to what the conversation is doing, the others loop.
use std::collections::BTreeMap;

pub const COLUMNS: u32 = 8;
pub const ROWS: u32 = 11;
/// One frame as it is drawn, in pixels: the sheet's cell at half size.
pub const CELL: (f32, f32) = (96., 104.);
/// How long a frame stays, in milliseconds.
pub const FRAME_MS: u64 = 140;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Idle,
    Waving,
    Jumping,
    Failed,
    Waiting,
    Running,
    Review,
}

impl Mood {
    /// The row on the sheet, and the name its frame count is kept under.
    fn row(self) -> (u32, &'static str, u8) {
        match self {
            Mood::Idle => (0, "idle", 7),
            Mood::Waving => (3, "waving", 4),
            Mood::Jumping => (4, "jumping", 5),
            Mood::Failed => (5, "failed", 8),
            Mood::Waiting => (6, "waiting", 6),
            Mood::Running => (7, "running", 6),
            Mood::Review => (8, "review", 6),
        }
    }

    /// Played once, then back to what the conversation is doing.
    fn once(self) -> bool {
        matches!(self, Mood::Waving | Mood::Jumping | Mood::Failed)
    }

    /// What the pet is doing, for the tooltip.
    pub fn label(self) -> &'static str {
        match self {
            Mood::Idle | Mood::Waving => "Idle",
            Mood::Jumping => "Done",
            Mood::Failed => "Failed",
            Mood::Waiting => "Needs you",
            Mood::Running => "Working",
            Mood::Review => "Reviewing",
        }
    }
}

/// What the conversation on screen is doing, as the pet sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// A turn is running.
    pub running: bool,
    /// An approval or an answer is waited for.
    pub waiting: bool,
    /// The turn is being reviewed.
    pub reviewing: bool,
    /// The last turn ended in an error.
    pub failed: bool,
}

impl Activity {
    /// The mood that lasts while this goes on. Being needed comes first.
    pub fn mood(self) -> Mood {
        if self.waiting {
            Mood::Waiting
        } else if self.reviewing {
            Mood::Review
        } else if self.running {
            Mood::Running
        } else {
            Mood::Idle
        }
    }

    fn busy(self) -> bool {
        self.running || self.reviewing || self.waiting
    }
}

/// Which frame the pet is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Player {
    mood: Mood,
    frame: u8,
    seen: Activity,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            mood: Mood::Idle,
            frame: 0,
            seen: Activity::default(),
        }
    }
}

impl Player {
    pub fn mood(&self) -> Mood {
        self.mood
    }

    fn play(&mut self, mood: Mood) {
        if self.mood != mood {
            self.mood = mood;
            self.frame = 0;
        }
    }

    /// Takes in what the conversation is doing now. Work that ends makes
    /// the pet jump, or slump when it ended in an error.
    pub fn observe(&mut self, now: Activity) {
        let before = std::mem::replace(&mut self.seen, now);
        if now == before {
            return;
        }
        if before.busy() && !now.busy() {
            self.play(if now.failed {
                Mood::Failed
            } else {
                Mood::Jumping
            });
        } else if now.busy() || !self.mood.once() {
            self.play(now.mood());
        }
    }

    /// A background conversation or run ended, possibly while other work runs.
    pub fn completed(&mut self, failed: bool) {
        if self.seen.waiting {
            return;
        }
        self.mood = if failed { Mood::Failed } else { Mood::Jumping };
        self.frame = 0;
    }

    /// A click: an idle pet waves; a busy one is left to it.
    pub fn poke(&mut self) {
        if self.mood == Mood::Idle {
            self.play(Mood::Waving);
        }
    }

    /// Moves on one frame. Returns whether what is drawn changed.
    pub fn tick(&mut self, frames: &BTreeMap<String, u8>) -> bool {
        let before = self.cell();
        let count = self.count(frames);
        if self.frame + 1 < count {
            self.frame += 1;
        } else if self.mood.once() {
            self.mood = self.seen.mood();
            self.frame = 0;
        } else {
            self.frame = 0;
        }
        self.cell() != before
    }

    fn count(&self, frames: &BTreeMap<String, u8>) -> u8 {
        let (_, name, usual) = self.mood.row();
        frames.get(name).copied().unwrap_or(usual).clamp(1, 8)
    }

    /// The row and column drawn now.
    pub fn cell(&self) -> (u32, u32) {
        (self.mood.row().0, u32::from(self.frame))
    }
}

/// Where the whole sheet is put so that an animation or pointer-pose cell
/// fills its native clipped rectangle. Shared by both renderers.
pub fn offset((row, column): (u32, u32)) -> (f32, f32) {
    (-(column as f32) * CELL.0, -(row as f32) * CELL.1)
}

/// Each pet view owns its image cache. Clear it only when the sheet changes,
/// including an in-place replacement, or when the companion disappears.
pub fn sheet_changed(
    before: Option<&wisp_server::desktop::PetLook>,
    after: Option<&wisp_server::desktop::PetLook>,
) -> bool {
    before.map(|look| (&look.sheet, look.sheet_revision))
        != after.map(|look| (&look.sheet, look.sheet_revision))
}

/// One configuration epoch for every window. Reads may complete together;
/// writes invalidate earlier reads and only one configuration save is admitted.
#[derive(Default)]
pub struct ConfigEpoch {
    revision: u64,
    pub pending: bool,
}
impl ConfigEpoch {
    pub fn read(&self) -> Option<u64> {
        (!self.pending).then_some(self.revision)
    }
    pub fn save(&mut self) -> Option<u64> {
        if self.pending {
            return None;
        }
        self.revision = self.revision.wrapping_add(1);
        self.pending = true;
        Some(self.revision)
    }
    pub fn accept(&mut self, ticket: u64, saving: bool) -> bool {
        if ticket != self.revision {
            return false;
        }
        if saving {
            self.pending = false;
            true
        } else {
            !self.pending
        }
    }
    pub fn imported(&mut self) {
        if !self.pending {
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

/// Cross-project activity for a desktop pet. Poll failures are not snapshots;
/// the caller keeps the last good state. The first read never celebrates old work.
#[derive(Default)]
pub struct DesktopActivity {
    previous: Option<wisp_dto::native_pet::Snapshot>,
    pub target: Option<wisp_dto::native_pet::Target>,
    pub run_title: Option<String>,
}
impl DesktopActivity {
    pub fn observe(&mut self, snapshot: wisp_dto::native_pet::Snapshot, player: &mut Player) {
        let busy =
            |s: &wisp_dto::native_pet::SessionActivity| s.running || s.waiting || s.reviewing;
        let mut finished = false;
        let mut failed = false;
        if let Some(before) = &self.previous {
            for now in &snapshot.sessions {
                let ended = before
                    .sessions
                    .iter()
                    .find(|old| old.id == now.id)
                    .map(|old| busy(old) || old.generation != now.generation)
                    .unwrap_or(now.generation > 0);
                if !busy(now) && ended {
                    finished = true;
                    failed |= now.failed;
                }
            }
            finished |= before
                .runs
                .iter()
                .any(|old| !snapshot.runs.iter().any(|now| now.id == old.id));
        }
        let now = Activity {
            running: !snapshot.runs.is_empty() || snapshot.sessions.iter().any(|s| s.running),
            waiting: snapshot.sessions.iter().any(|s| s.waiting),
            reviewing: snapshot.sessions.iter().any(|s| s.reviewing),
            failed,
        };
        player.observe(now);
        if finished {
            player.completed(failed);
        }
        // Keep an existing waiting target until it is answered, then choose a
        // stable next one. Hidden projects contribute a mood but no target.
        let targets: Vec<_> = snapshot
            .sessions
            .iter()
            .filter(|s| s.waiting)
            .filter_map(|s| s.target.as_ref())
            .collect();
        if self
            .target
            .as_ref()
            .is_none_or(|old| !targets.contains(&old))
        {
            self.target = targets.first().cloned().cloned();
        }
        self.run_title = snapshot
            .runs
            .iter()
            .find(|run| !run.title.is_empty())
            .map(|run| run.title.clone());
        self.previous = Some(snapshot);
    }
}

/// Idle walking and the v2 atlas's sixteen pointer directions. Pure clock and
/// coordinates keep movement, bounds and reduced-motion behavior testable.
#[derive(Default)]
pub struct Motion {
    pub x: f32,
    walk: Option<(f32, f32, u64, u64)>,
    next_roam: u64,
    step: u64,
    pointer: Option<(f32, f32)>,
    looking: Option<(u32, u32, u64)>,
}
impl Motion {
    pub fn frame(
        &mut self,
        now: u64,
        mood: Mood,
        reduced: bool,
        roam_width: f32,
        pointer: Option<(f32, f32)>,
        frames: &BTreeMap<String, u8>,
    ) -> Option<(u32, u32)> {
        let limit = if roam_width.is_finite() {
            roam_width.clamp(0., 360.)
        } else {
            0.
        };
        self.x = self.x.clamp(-limit, 0.);
        if mood != Mood::Idle || reduced {
            self.walk = None;
            self.looking = None;
            self.next_roam = now.saturating_add(5_000);
            return reduced.then(|| (mood.row().0, 0));
        }
        if pointer != self.pointer {
            self.pointer = pointer;
            self.looking = pointer
                .and_then(|(dx, dy)| looking_cell(dx, dy))
                .map(|(row, col)| (row, col, now.saturating_add(900)));
        }
        if let Some((from, to, start, duration)) = self.walk {
            let elapsed = now.saturating_sub(start);
            self.x =
                (from + (to - from) * (elapsed as f32 / duration as f32).min(1.)).clamp(-limit, 0.);
            if elapsed < duration {
                let (row, name) = if to > from {
                    (1, "running-right")
                } else {
                    (2, "running-left")
                };
                let count = frames.get(name).copied().unwrap_or(8).clamp(1, 8);
                return Some((row, ((elapsed / 125) % u64::from(count)) as u32));
            }
            self.walk = None;
            self.next_roam = now.saturating_add(5_000 + self.step % 6_000);
        }
        if self.next_roam == 0 {
            self.next_roam = now.saturating_add(5_000);
        }
        if now >= self.next_roam && limit > 0. {
            self.step = self.step.wrapping_add(3_791);
            let target = -limit * ((self.step % 80 + 20) as f32 / 100.);
            let distance = (target - self.x).abs();
            if distance >= 45. {
                self.walk = Some((
                    self.x,
                    target,
                    now,
                    (distance * 8.).clamp(650., 2_100.) as u64,
                ));
                self.looking = None;
            } else {
                self.next_roam = now.saturating_add(5_000);
            }
        }
        self.looking
            .filter(|(_, _, until)| now < *until)
            .map(|(row, col, _)| (row, col))
    }
}

pub fn looking_cell(dx: f32, dy: f32) -> Option<(u32, u32)> {
    let distance = dx.hypot(dy);
    if !distance.is_finite() || !(42.0..=380.0).contains(&distance) {
        return None;
    }
    let degrees = dx.atan2(-dy).to_degrees().rem_euclid(360.);
    let direction = ((degrees / 22.5).round() as u32) % 16;
    Some((9 + direction / 8, direction % 8))
}

/// The folder field holds this choice already, so saving would change
/// nothing.
pub fn replace_folder(typed: &str, previous: Option<&str>, saved: Option<&str>) -> bool {
    saved
        .or(previous)
        .map(|before| unchanged(typed, before))
        .unwrap_or_else(|| typed.trim().is_empty())
}

pub fn unchanged(typed: &str, saved: &str) -> bool {
    typed.trim() == saved.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pet_sheet_cache_changes_for_content_path_removal_and_recovery_only() {
        let look = wisp_server::desktop::PetLook {
            name: "Mochi".into(),
            description: String::new(),
            sheet: "sheet.png".into(),
            sheet_revision: [1; 32],
            frames: BTreeMap::new(),
        };
        assert!(sheet_changed(None, Some(&look)));
        assert!(sheet_changed(Some(&look), None));
        assert!(!sheet_changed(None, None));
        let mut replacement = look.clone();
        replacement.name = "New name".into();
        replacement.frames.insert("idle".into(), 2);
        assert!(!sheet_changed(Some(&look), Some(&replacement)));
        replacement.sheet_revision = [2; 32];
        assert!(sheet_changed(Some(&look), Some(&replacement)));
        replacement.sheet_revision = look.sheet_revision;
        replacement.sheet = "other.png".into();
        assert!(sheet_changed(Some(&look), Some(&replacement)));
    }

    fn session(id: &str, generation: u64, running: bool) -> wisp_dto::native_pet::SessionActivity {
        wisp_dto::native_pet::SessionActivity {
            id: id.into(),
            generation,
            running,
            ..Default::default()
        }
    }

    #[test]
    fn desktop_activity_tracks_cross_project_work_and_stable_waiting_targets() {
        use wisp_dto::native_pet::{Snapshot, Target};
        let mut activity = DesktopActivity::default();
        let mut player = Player::default();
        let mut a = session("a", 1, true);
        a.waiting = true;
        a.target = Some(Target {
            project_id: "p1".into(),
            session_id: "a".into(),
        });
        let mut b = session("b", 1, true);
        b.reviewing = true;
        activity.observe(
            Snapshot {
                sessions: vec![a.clone(), b.clone()],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Waiting);
        assert_eq!(activity.target.as_ref().unwrap().session_id, "a");
        b.waiting = true;
        b.target = Some(Target {
            project_id: "p2".into(),
            session_id: "b".into(),
        });
        activity.observe(
            Snapshot {
                sessions: vec![b.clone(), a.clone()],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(activity.target.as_ref().unwrap().session_id, "a");
        a.waiting = false;
        a.target = None;
        activity.observe(
            Snapshot {
                sessions: vec![b.clone(), a],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(activity.target.as_ref().unwrap().session_id, "b");
        b.target = None; // privacy changes keep the mood but revoke navigation
        activity.observe(
            Snapshot {
                sessions: vec![b],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Waiting);
        assert_eq!(activity.target, None);
    }

    #[test]
    fn desktop_activity_does_not_replay_old_failures_and_notices_turns_between_polls() {
        use wisp_dto::native_pet::Snapshot;
        let mut activity = DesktopActivity::default();
        let mut player = Player::default();
        let mut a = session("a", 2, false);
        a.failed = true;
        activity.observe(
            Snapshot {
                sessions: vec![a.clone()],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Idle);
        a.generation = 4;
        activity.observe(
            Snapshot {
                sessions: vec![a.clone()],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Failed);
        for _ in 0..8 {
            player.tick(&BTreeMap::new());
        }
        assert_eq!(player.mood(), Mood::Idle);
        activity.observe(
            Snapshot {
                sessions: vec![a.clone()],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Idle);
        a.running = true;
        activity.observe(
            Snapshot {
                sessions: vec![a.clone()],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Running);
        a.running = false;
        a.failed = false;
        activity.observe(
            Snapshot {
                sessions: vec![a],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Jumping);
    }

    #[test]
    fn desktop_activity_notices_a_new_conversation_that_finished_between_polls() {
        use wisp_dto::native_pet::Snapshot;
        let mut activity = DesktopActivity::default();
        let mut player = Player::default();
        activity.observe(Snapshot::default(), &mut player);
        let mut finished = session("new-fast-turn", 2, false);
        finished.failed = true;
        activity.observe(
            Snapshot {
                sessions: vec![finished.clone()],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Failed);
        for _ in 0..8 {
            player.tick(&BTreeMap::new());
        }
        let unused = session("new-unused-draft", 0, false);
        activity.observe(
            Snapshot {
                sessions: vec![finished, unused],
                runs: vec![],
            },
            &mut player,
        );
        assert_eq!(player.mood(), Mood::Idle);
    }

    #[test]
    fn desktop_activity_celebrates_a_background_run_once_then_returns_to_other_work() {
        use wisp_dto::native_pet::{RunActivity, Snapshot};
        let mut activity = DesktopActivity::default();
        let mut player = Player::default();
        let remaining = Snapshot {
            sessions: vec![session("working", 1, true)],
            runs: vec![],
        };
        let mut before = remaining.clone();
        before.runs = vec![RunActivity {
            id: "r".into(),
            title: "Count reads".into(),
        }];
        activity.observe(before, &mut player);
        assert_eq!(activity.run_title.as_deref(), Some("Count reads"));
        activity.observe(remaining.clone(), &mut player);
        assert_eq!(player.mood(), Mood::Jumping);
        for _ in 0..5 {
            player.tick(&BTreeMap::new());
        }
        assert_eq!(player.mood(), Mood::Running);
        activity.observe(remaining, &mut player);
        assert_eq!(player.mood(), Mood::Running);
        assert_eq!(activity.run_title, None);
    }

    #[test]
    fn pet_pointer_uses_all_sixteen_atlas_directions_and_ignores_near_far_invalid_points() {
        for direction in 0..16 {
            let angle = (direction as f32 * 22.5).to_radians();
            assert_eq!(
                looking_cell(angle.sin() * 100., -angle.cos() * 100.),
                Some((9 + direction / 8, direction % 8))
            );
        }
        for (x, y) in [
            (0., 0.),
            (10., 10.),
            (381., 0.),
            (f32::NAN, 0.),
            (0., f32::INFINITY),
        ] {
            assert_eq!(looking_cell(x, y), None);
        }
    }

    #[test]
    fn pet_motion_expires_pointer_pose_and_stops_walking_for_work_or_reduced_motion() {
        let frames = BTreeMap::new();
        let mut motion = Motion::default();
        assert_eq!(
            motion.frame(1, Mood::Idle, false, 300., Some((100., 0.)), &frames),
            Some((9, 4))
        );
        assert_eq!(
            motion.frame(902, Mood::Idle, false, 300., Some((100., 0.)), &frames),
            None
        );
        motion.frame(5_002, Mood::Idle, false, 300., None, &frames);
        assert!(motion.walk.is_some());
        assert_eq!(
            motion
                .frame(5_300, Mood::Idle, false, 300., None, &frames)
                .unwrap()
                .0,
            2
        );
        assert!((-300.0..0.0).contains(&motion.x));
        assert_eq!(
            motion.frame(5_301, Mood::Running, false, 300., None, &frames),
            None
        );
        assert!(motion.walk.is_none());
        motion.frame(11_000, Mood::Idle, false, 300., None, &frames);
        assert!(motion.walk.is_some());
        assert_eq!(
            motion.frame(11_100, Mood::Idle, true, 300., Some((100., 0.)), &frames),
            Some((0, 0))
        );
        assert!(motion.walk.is_none());
        motion.frame(20_000, Mood::Idle, false, 20., None, &frames);
        assert!((-20.0..=0.0).contains(&motion.x));
        motion.frame(21_000, Mood::Idle, false, f32::NAN, None, &frames);
        assert_eq!(motion.x, 0.);
    }

    #[test]
    fn pet_folder_responses_keep_text_typed_after_a_load_or_save_started() {
        assert!(replace_folder("", None, None));
        assert!(!replace_folder("new", None, None));
        assert!(replace_folder(" old ", Some("old"), None));
        assert!(!replace_folder("new", Some("old"), None));
        assert!(replace_folder("saved", Some("old"), Some("saved")));
        assert!(!replace_folder("new", Some("old"), Some("saved")));
    }

    #[test]
    fn pet_configuration_is_shared_without_rejecting_concurrent_window_reads() {
        let mut config = ConfigEpoch::default();
        let a = config.read().unwrap();
        let b = config.read().unwrap();
        assert!(config.accept(a, false));
        assert!(config.accept(b, false));
        let save = config.save().unwrap();
        assert!(!config.accept(a, false));
        assert!(!config.accept(b, false));
        assert_eq!(config.read(), None);
        assert_eq!(config.save(), None);
        config.imported(); // a pending native choice has priority
        assert!(config.accept(save, true));
        assert!(!config.pending);
        assert!(!config.accept(a, false));
        let read = config.read().unwrap();
        config.imported();
        assert!(!config.accept(read, false));
        let after_import = config.read().unwrap();
        assert!(config.accept(after_import, false));
    }

    fn frames() -> BTreeMap<String, u8> {
        BTreeMap::from([("idle".to_owned(), 3), ("jumping".to_owned(), 2)])
    }

    fn running() -> Activity {
        Activity {
            running: true,
            ..Activity::default()
        }
    }

    #[test]
    fn being_needed_outranks_reviewing_and_working() {
        let mut now = Activity {
            running: true,
            waiting: true,
            reviewing: true,
            failed: false,
        };
        assert_eq!(now.mood(), Mood::Waiting);
        now.waiting = false;
        assert_eq!(now.mood(), Mood::Review);
        now.reviewing = false;
        assert_eq!(now.mood(), Mood::Running);
        assert_eq!(Activity::default().mood(), Mood::Idle);
    }

    #[test]
    fn a_loop_goes_round_and_uses_the_folders_frame_counts() {
        let mut pet = Player::default();
        let frames = frames();
        let mut columns = vec![pet.cell().1];
        for _ in 0..4 {
            assert!(pet.tick(&frames));
            columns.push(pet.cell().1);
        }
        assert_eq!(columns, [0, 1, 2, 0, 1]);
        assert_eq!(pet.cell().0, 0);
        // A row the folder says nothing of has its usual length.
        pet.observe(running());
        assert_eq!(pet.cell(), (7, 0));
        for _ in 0..5 {
            pet.tick(&frames);
        }
        assert_eq!(pet.cell(), (7, 5));
        pet.tick(&frames);
        assert_eq!(pet.cell(), (7, 0));
    }

    #[test]
    fn finished_work_is_a_jump_and_failed_work_a_slump_played_once() {
        let frames = frames();
        let mut pet = Player::default();
        pet.observe(running());
        pet.observe(Activity::default());
        assert_eq!(pet.mood(), Mood::Jumping);
        pet.tick(&frames);
        assert_eq!(pet.cell(), (4, 1));
        pet.tick(&frames);
        assert_eq!(pet.mood(), Mood::Idle);

        pet.observe(running());
        pet.observe(Activity {
            failed: true,
            ..Activity::default()
        });
        assert_eq!(pet.mood(), Mood::Failed);
        // New work cuts the slump short.
        pet.observe(running());
        assert_eq!(pet.mood(), Mood::Running);
        // A failure noted while nothing ran does not replay it.
        let mut quiet = Player::default();
        quiet.observe(Activity {
            failed: true,
            ..Activity::default()
        });
        assert_eq!(quiet.mood(), Mood::Idle);
    }

    #[test]
    fn a_click_waves_only_an_idle_pet() {
        let frames = frames();
        let mut pet = Player::default();
        pet.poke();
        assert_eq!(pet.mood(), Mood::Waving);
        // Work that starts during the wave takes over at once.
        pet.observe(running());
        assert_eq!(pet.mood(), Mood::Running);
        pet.poke();
        assert_eq!(pet.mood(), Mood::Running);
        // A wave that is left alone ends in what is going on.
        let mut idle = Player::default();
        idle.poke();
        for _ in 0..4 {
            idle.tick(&frames);
        }
        assert_eq!(idle.mood(), Mood::Idle);
    }

    #[test]
    fn the_sheet_is_moved_so_the_frame_fills_the_box() {
        let mut pet = Player::default();
        assert_eq!(offset(pet.cell()), (0., 0.));
        pet.observe(running());
        pet.tick(&BTreeMap::new());
        assert_eq!(offset(pet.cell()), (-CELL.0, -7. * CELL.1));
        assert!(unchanged(" /pets/mochi ", "/pets/mochi"));
        assert!(!unchanged("/pets/other", "/pets/mochi"));
    }
}

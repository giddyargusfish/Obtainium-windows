//! Local, offline storage for an automatic worker's progress. The worker
//! must hold the shared check lock across read, durable start, work and
//! durable finish. This module never obtains consent or starts a check.
use super::{
    AlertGroup, AlertKey, BatchOutcome, Conditions, Decision, LastBatch, Preferences, Receipts,
    decide,
};
use crate::{Repo, Tracked};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    num::{NonZeroU8, NonZeroU64},
    path::Path,
};

const FILE: &str = "periodic-progress.json";
const SCHEMA: u8 = 1;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_RECEIPTS: usize = 10_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Active {
    #[default]
    Idle,
    Started {
        at: u64,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Checkpoint {
    #[default]
    NoBatch,
    Complete {
        at: u64,
    },
    MoreRows {
        at: u64,
        after: String,
    },
    TemporaryFailure {
        at: u64,
        consecutive: NonZeroU8,
        retry_after_seconds: Option<u64>,
        after: Option<String>,
    },
}

impl Checkpoint {
    fn last(&self) -> Option<LastBatch> {
        let (finished_at, outcome) = match *self {
            Self::NoBatch => return None,
            Self::Complete { at } => (at, BatchOutcome::Complete),
            Self::MoreRows { at, .. } => (at, BatchOutcome::MoreRows),
            Self::TemporaryFailure {
                at,
                consecutive,
                retry_after_seconds,
                ..
            } => (
                at,
                BatchOutcome::TemporarilyFailed {
                    consecutive: consecutive.get(),
                    retry_after_seconds,
                },
            ),
        };
        Some(LastBatch {
            finished_at,
            outcome,
        })
    }

    fn cursor(&self) -> Option<&str> {
        match self {
            Self::MoreRows { after, .. } => Some(after),
            Self::TemporaryFailure { after, .. } => after.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Journal {
    revision: u64,
    start_revision: Option<u64>,
    active: Active,
    checkpoint: Checkpoint,
    receipts: Receipts,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Disk {
    schema: u8,
    revision: NonZeroU64,
    active: Active,
    checkpoint: Checkpoint,
    accepted: Vec<(String, AlertKey)>,
}

fn canonical(source: &str) -> bool {
    Repo::parse(source).is_ok_and(|repo| repo.key() == source)
}

impl Disk {
    fn into_journal(self) -> Result<Journal, String> {
        let invalid = || {
            "Periodic progress has invalid or unsupported state. Automatic checking must stay paused.".to_owned()
        };
        if self.schema != SCHEMA
            || self.accepted.len() > MAX_RECEIPTS
            || self.checkpoint.cursor().is_some_and(|s| !canonical(s))
            || self
                .checkpoint
                .last()
                .is_some_and(|last| last.finished_at == 0)
            || matches!(self.active, Active::Started { at } if at == 0 || self.checkpoint.last().is_some_and(|last| last.finished_at > at))
        {
            return Err(invalid());
        }
        let mut receipts = Receipts::default();
        for (source, receipt) in self.accepted {
            let tag_ok = |tag| crate::forges::valid_tag(tag);
            if !canonical(&source)
                || !tag_ok(&receipt.tag)
                || !tag_ok(&receipt.baseline)
                || receipt.tag == receipt.baseline
                || receipt.options.validate().is_err()
                || receipts.0.insert(source, receipt).is_some()
            {
                return Err(invalid());
            }
        }
        Ok(Journal {
            revision: self.revision.get(),
            start_revision: None,
            active: self.active,
            checkpoint: self.checkpoint,
            receipts,
        })
    }
}

impl Journal {
    /// An absent file carries no claim about consent or whether automatic
    /// work ever ran. Broken, oversized and newer formats are errors; never
    /// treat them as permission to start over or overwrite the evidence.
    pub fn read(folder: &Path) -> Result<Option<Self>, String> {
        let file = match File::open(folder.join(FILE)) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("Could not open periodic progress: {err}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("Could not read periodic progress: {err}"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(
                "Periodic progress is too large. Automatic checking must stay paused.".into(),
            );
        }
        serde_json::from_slice::<Disk>(&bytes)
            .map_err(|_| {
                "Periodic progress is not recognized. Automatic checking must stay paused."
                    .to_owned()
            })?
            .into_journal()
            .map(Some)
    }

    /// Persist while holding the shared Windows session check lock. The
    /// caller must keep that lock across the entire transaction. Write the
    /// start marker before any network request, and if that write fails do
    /// not start. If the final write fails, the old marker remains blocking.
    pub fn write(&mut self, folder: &Path) -> Result<(), String> {
        // Don't implicitly repair a failed or incompatible previous read.
        let current = Self::read(folder)?.map_or(0, |state| state.revision);
        if current != self.revision {
            return Err(
                "Periodic progress changed. Read the current state before trying again.".into(),
            );
        }
        let revision = current
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or("Periodic progress revision limit reached.")?;
        if self.receipts.0.len() > MAX_RECEIPTS {
            return Err("Too many accepted periodic alert receipts.".into());
        }
        let mut accepted: Vec<_> = self
            .receipts
            .0
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        accepted.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let disk = Disk {
            schema: SCHEMA,
            revision,
            active: self.active,
            checkpoint: self.checkpoint.clone(),
            accepted,
        };
        let data = serde_json::to_vec(&disk).map_err(|_| "Could not encode periodic progress.")?;
        disk.into_journal()?;
        if data.len() as u64 > MAX_BYTES {
            return Err("Periodic progress is too large to save.".into());
        }
        crate::replace_config(&folder.join(FILE), &data)
            .map_err(|err| format!("Could not save periodic progress: {err}"))?;
        self.revision = revision.get();
        Ok(())
    }

    pub fn after(&self) -> Option<&str> {
        self.checkpoint.cursor()
    }
    pub(super) fn next_failure_count(&self) -> u8 {
        match self.checkpoint.last().map(|last| last.outcome) {
            Some(BatchOutcome::TemporarilyFailed { consecutive, .. }) => {
                consecutive.saturating_add(1)
            }
            _ => 1,
        }
    }
    pub fn receipts(&self) -> &Receipts {
        &self.receipts
    }

    pub fn plan(&self, prefs: Preferences, conditions: Conditions, now: u64) -> Decision {
        let normal = decide(prefs, conditions, now, self.checkpoint.last());
        if !matches!(
            normal,
            Decision::Disabled | Decision::InvalidCadence | Decision::Busy
        ) && matches!(self.active, Active::Started { .. })
        {
            Decision::InterruptedBatch
        } else {
            normal
        }
    }

    pub fn begin(
        &mut self,
        prefs: Preferences,
        conditions: Conditions,
        at: u64,
    ) -> Result<(), Decision> {
        let decision = self.plan(prefs, conditions, at);
        if decision != Decision::Run {
            return Err(decision);
        }
        if at == 0 {
            return Err(Decision::ClockChanged);
        }
        self.active = Active::Started { at };
        self.start_revision = Some(self.revision);
        Ok(())
    }

    /// `last_attempted` must be from the actual bounded run, not a planned row
    /// or a successful-install claim. An error before trying a source may
    /// preserve the old cursor, but partial progress must never move it back.
    pub fn finish(
        &mut self,
        at: u64,
        outcome: BatchOutcome,
        last_attempted: Option<&Repo>,
    ) -> Result<(), String> {
        if self
            .start_revision
            .is_none_or(|before| self.revision <= before)
            || !matches!(self.active, Active::Started { at: start } if at >= start)
        {
            return Err("Periodic batch was not started, or the clock moved back.".into());
        }
        let previous = self.after();
        let next = last_attempted.map(Repo::key);
        if next
            .as_ref()
            .is_some_and(|key| !canonical(key) || previous.is_some_and(|old| key.as_str() <= old))
        {
            return Err("The periodic batch cursor did not advance.".into());
        }
        self.checkpoint = match outcome {
            BatchOutcome::Complete => Checkpoint::Complete { at },
            BatchOutcome::MoreRows => Checkpoint::MoreRows {
                at,
                after: next
                    .ok_or("A partial periodic batch must identify its last attempted source.")?,
            },
            BatchOutcome::TemporarilyFailed {
                consecutive,
                retry_after_seconds,
            } => Checkpoint::TemporaryFailure {
                at,
                consecutive: NonZeroU8::new(consecutive)
                    .ok_or("Temporary failure count must be at least one.")?,
                retry_after_seconds,
                after: next.or_else(|| previous.map(str::to_owned)),
            },
        };
        self.active = Active::Idle;
        self.start_revision = None;
        Ok(())
    }

    /// Only call this for a group the OS accepted after current consent and
    /// source checks. Keep a failed write visible; don't resend on the basis
    /// of a guessed receipt. OS acknowledgement/recovery is not wired here.
    pub fn acknowledge(&mut self, group: AlertGroup, current: &[Tracked]) {
        group.acknowledge(&mut self.receipts);
        self.receipts.prune(current);
    }
}

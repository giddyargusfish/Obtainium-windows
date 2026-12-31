//! Local, opt-in fixture journal for the provider-wide hold. The eventual
//! caller must hold the shared check-profile lock for load, requests, and
//! settlement. This file never supplies consent or creates an OS schedule.
use super::{Batch, Clock, Limit, Window};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

const NAME: &str = "github-cooldown.json";
const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Read,
    Invalid,
    Changed,
    Write,
    Interrupted,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Disk {
    schema: u32,
    observed_at: u64,
    state: State,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum State {
    InFlight,
    Clear,
    Until {
        wall_not_before: u64,
        minimum_elapsed: u64,
    },
    NeedsReview,
}

fn valid_epoch(time: u64) -> bool {
    UNIX_EPOCH.checked_add(Duration::from_secs(time)).is_some()
}

impl Disk {
    fn validate(self) -> Result<Self, Error> {
        if self.schema != SCHEMA || !valid_epoch(self.observed_at) {
            return Err(Error::Invalid);
        }
        if let State::Until {
            wall_not_before,
            minimum_elapsed,
        } = self.state
            && (wall_not_before < self.observed_at
                || !valid_epoch(wall_not_before)
                || minimum_elapsed == 0
                || !valid_epoch(minimum_elapsed))
        {
            return Err(Error::Invalid);
        }
        Ok(self)
    }

    fn restore(self, now: Clock) -> (Option<Limit>, bool) {
        if now.unix_seconds < self.observed_at || !valid_epoch(now.unix_seconds) {
            return (Some(Limit::NeedsReview), true);
        }
        let limit = match self.state {
            State::Clear => None,
            // We cannot prove when an interrupted network response last
            // spent quota, so never assume it did not happen.
            State::InFlight | State::NeedsReview => Some(Limit::NeedsReview),
            State::Until {
                wall_not_before,
                minimum_elapsed,
            } => {
                // A new monotonic origin cannot attest to earlier elapsed
                // time. Start the remaining recorded interval again; a jump
                // forward in wall time alone cannot release the hold.
                Some(
                    now.elapsed
                        .checked_add(Duration::from_secs(minimum_elapsed))
                        .map_or(Limit::NeedsReview, |elapsed| {
                            Limit::Until(Clock {
                                unix_seconds: wall_not_before,
                                elapsed,
                            })
                        }),
                )
            }
        };
        (limit, false)
    }
}

#[derive(Debug)]
pub(super) struct Storage {
    path: PathBuf,
    expected: Option<Vec<u8>>,
    armed: bool,
    fault: Option<Error>,
}

fn bytes(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Read),
        Ok(meta) if !meta.file_type().is_file() || meta.len() > MAX_BYTES => {
            return Err(Error::Invalid);
        }
        Ok(_) => (),
    }
    let mut data = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut data))
        .map_err(|_| Error::Read)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(Error::Invalid);
    }
    Ok(Some(data))
}

impl Storage {
    fn verify(&self) -> Result<(), Error> {
        if bytes(&self.path)? != self.expected {
            Err(Error::Changed)
        } else {
            Ok(())
        }
    }

    fn write(&mut self, state: State, at: u64) -> Result<(), Error> {
        self.verify()?;
        if !self.path.parent().is_some_and(Path::is_dir) {
            return Err(Error::Write);
        }
        let disk = Disk {
            schema: SCHEMA,
            observed_at: at,
            state,
        }
        .validate()?;
        let next = serde_json::to_vec(&disk).map_err(|_| Error::Invalid)?;
        if next.len() as u64 > MAX_BYTES {
            return Err(Error::Invalid);
        }
        crate::replace_config(&self.path, &next).map_err(|_| Error::Write)?;
        self.expected = Some(next);
        Ok(())
    }

    pub(super) fn arm(&mut self, at: Clock) -> Result<(), Error> {
        if let Some(error) = &self.fault {
            return Err(error.clone());
        }
        let result = if self.armed {
            self.verify()
        } else {
            self.write(State::InFlight, at.unix_seconds)
        };
        if let Err(why) = &result {
            self.fault = Some(why.clone());
        } else {
            self.armed = true;
        }
        result
    }
}

pub struct DurableWindow(Window);

impl DurableWindow {
    /// Inspect only; missing state does not supply approval and writes no
    /// files. Unreadable, malformed and newer formats are not reset.
    pub fn read(folder: &Path, at: Clock) -> Result<Self, Error> {
        if !valid_epoch(at.unix_seconds) {
            return Err(Error::Invalid);
        }
        let path = folder.join(NAME);
        let expected = bytes(&path)?;
        let (limit, clock_changed) = expected
            .as_deref()
            .map(|data| {
                serde_json::from_slice::<Disk>(data)
                    .map_err(|_| Error::Invalid)?
                    .validate()
            })
            .transpose()?
            .map_or((None, false), |disk| disk.restore(at));
        Ok(Self(Window {
            last: Some(at),
            limit,
            clock_changed,
            storage: Some(Storage {
                path,
                expected,
                armed: false,
                fault: None,
            }),
        }))
    }

    /// The batch is lazily armed immediately before the first admitted
    /// request. A no-op or disabled call writes nothing. If progress cannot
    /// be settled, do not return the result as a usable completed batch.
    pub fn run<T>(
        &mut self,
        enabled: bool,
        work: impl FnOnce(&mut Batch<'_>) -> T,
    ) -> Result<Option<T>, Error> {
        if !enabled {
            return Ok(None);
        }
        let storage = self.0.storage.as_mut().ok_or(Error::Invalid)?;
        if let Some(error) = &storage.fault {
            return Err(error.clone());
        }
        if storage.armed {
            return Err(Error::Interrupted);
        }
        if let Err(why) = storage.verify() {
            storage.fault = Some(why.clone());
            return Err(why);
        }
        let result = work(&mut self.0.begin_batch());
        let now = self.0.last.ok_or(Error::Invalid)?;
        let storage = self.0.storage.as_mut().ok_or(Error::Invalid)?;
        if let Some(error) = &storage.fault {
            return Err(error.clone());
        }
        if storage.armed {
            let state = match (self.0.clock_changed, self.0.limit) {
                (true, _) | (_, Some(Limit::NeedsReview)) => State::NeedsReview,
                (false, None) => State::Clear,
                (false, Some(Limit::Until(due))) => {
                    let wall = due.unix_seconds.saturating_sub(now.unix_seconds);
                    let elapsed = due.elapsed.saturating_sub(now.elapsed);
                    State::Until {
                        wall_not_before: due.unix_seconds.max(now.unix_seconds),
                        minimum_elapsed: wall
                            .max(
                                elapsed
                                    .as_secs()
                                    .saturating_add(u64::from(elapsed.subsec_nanos() != 0)),
                            )
                            .max(1),
                    }
                }
            };
            if let Err(why) = storage.write(state, now.unix_seconds) {
                storage.fault = Some(why.clone());
                return Err(why);
            }
            storage.armed = false;
        }
        Ok(Some(result))
    }
}

//! Explicit search worker, rate-limit guard and native candidate review.
use super::*;
use obtainium_windows::{
    discovery::{self, Query, Results, SearchError, SearchReply},
    github_metadata::Wait,
};
use std::time::{Duration, Instant};

const CANDIDATE: u16 = 100;

struct Picker {
    menu: HMENU,
    // Keep the exact typed report alive for the entire menu session so the
    // displayed row and the staged repo cannot be swapped under selection.
    results: Results,
}

impl Picker {
    fn make(results: Results) -> Option<Self> {
        let handle = unsafe { CreatePopupMenu() };
        if handle.is_null() {
            return None;
        }
        let picker = Self {
            menu: handle,
            results,
        };
        let title = if picker.results.examined == 0 {
            "GitHub did not return matching repositories on this page.".to_string()
        } else if picker.results.candidates.is_empty() {
            "None of these results matched the public FOSS candidate rules.".to_string()
        } else {
            format!(
                "{} FOSS candidates from {} results",
                picker.results.candidates.len(),
                picker.results.examined
            )
        };
        if !picker.label(&title)
            || (picker.results.partial()
                && !picker.label("Partial results. Only one GitHub search page was read."))
            || (picker.results.malformed != 0
                && !picker.label("Some repository results could not be read."))
            || !picker
                .label("Repository license only; packages and release licenses were not checked.")
        {
            return None;
        }
        if unsafe { AppendMenuW(picker.menu, MF_SEPARATOR, 0, null_mut()) } == 0 {
            return None;
        }
        for (index, candidate) in picker.results.candidates.iter().enumerate() {
            let id = usize::from(CANDIDATE).checked_add(index)?;
            if id > u16::MAX as usize {
                return None;
            }
            let label = format!(
                "{}   |   {}",
                candidate.repo().key(),
                candidate.repository_license()
            );
            if unsafe { AppendMenuW(picker.menu, MF_STRING, id, wide(&label).as_ptr()) } == 0 {
                return None;
            }
        }
        Some(picker)
    }

    fn label(&self, text: &str) -> bool {
        (unsafe { AppendMenuW(self.menu, MF_STRING | MF_GRAYED, 0, wide(text).as_ptr()) }) != 0
    }

    fn choose(&self, ui: &mut Ui, command: u16) -> bool {
        let Some(index) = command.checked_sub(CANDIDATE) else {
            return false;
        };
        let Some(candidate) = self.results.candidates.get(usize::from(index)) else {
            return false;
        };
        if ui.path.is_none()
            || ui.pending.is_some()
            || ui.background_worker.is_some()
            || ui.editing_rule.is_some()
            || ui.install.is_some()
            || ui.marks.is_some()
            || ui.choosing_installed
            || ui.showing_background
        {
            return false;
        }
        ui.discovery.invalidate();
        set_text(ui.h(INPUT), &candidate.repository_url());
        ui.banner = "Repository staged in Add source. Review it before adding.".into();
        ui.refresh_actions();
        unsafe {
            SetFocus(ui.h(INPUT));
        }
        true
    }

    fn popup(&self, window: HWND, anchor: HWND) -> u16 {
        let mut anchor_rect = RECT::default();
        unsafe {
            GetWindowRect(anchor, &mut anchor_rect);
            TrackPopupMenu(
                self.menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN,
                anchor_rect.right,
                anchor_rect.bottom,
                0,
                window,
                std::ptr::null(),
            ) as u16
        }
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.menu);
        }
    }
}

#[derive(Clone)]
struct Ticket {
    revision: Arc<()>,
    input: String,
}

impl Ticket {
    fn current(&self, ui: &Ui) -> bool {
        Arc::ptr_eq(&self.revision, &ui.discovery.revision)
            && self.input == control_text(ui.h(INPUT))
    }
}

enum Cooldown {
    Until(Instant),
    NeedsReview,
}

type Transport = Box<dyn FnOnce(&Query) -> SearchReply + Send>;

#[derive(Default)]
pub(super) struct SearchState {
    revision: Arc<()>,
    pending: Option<(Ticket, mpsc::Receiver<SearchReply>)>,
    ready: Option<(Ticket, Results)>,
    cooldown: Option<Cooldown>,
    #[cfg(all(test, feature = "qa-fixtures"))]
    transport: Option<Transport>,
    #[cfg(all(test, feature = "qa-fixtures"))]
    menu_selection: Option<u16>,
}

impl SearchState {
    pub(super) fn invalidate(&mut self) {
        self.revision = Arc::new(());
        self.ready = None;
    }

    fn adopt_hold(&mut self, hold: Wait) {
        self.cooldown = Some(match hold {
            Wait::AtLeast(seconds) => Instant::now()
                .checked_add(Duration::from_secs(seconds.max(1)))
                .map_or(Cooldown::NeedsReview, Cooldown::Until),
            Wait::ManualReview => Cooldown::NeedsReview,
        });
    }

    fn hold_message(&self, now: Instant) -> Option<&'static str> {
        match self.cooldown {
            Some(Cooldown::Until(due)) if now < due => {
                Some("GitHub rate-limited search. Wait before trying again. No automatic retry.")
            }
            Some(Cooldown::NeedsReview) => Some(
                "GitHub search is paused for this session because the rate-limit reset could not be verified.",
            ),
            _ => None,
        }
    }
}

impl Ui {
    fn can_search(&self) -> bool {
        self.path.is_some()
            && self.pending.is_none()
            && self.background_worker.is_none()
            && self.installed_lookup.is_none()
            && self.install.is_none()
            && self.editing_rule.is_none()
            && self.marks.is_none()
            && !self.choosing_installed
            && !self.showing_background
    }

    pub(super) fn refresh_search_button(&self) {
        let searching = self.discovery.pending.is_some();
        let ready = self
            .discovery
            .ready
            .as_ref()
            .is_some_and(|(ticket, _)| ticket.current(self));
        set_text(
            self.h(SEARCH_GITHUB),
            if searching {
                "Searching…"
            } else if ready {
                "Search results…"
            } else {
                "Search GitHub"
            },
        );
        self.enable(
            SEARCH_GITHUB,
            !searching && self.can_search() && !control_text(self.h(INPUT)).trim().is_empty(),
        );
    }

    pub(super) fn search_command(&mut self) {
        if self.discovery.pending.is_some() || !self.can_search() {
            return;
        }
        if let Some((ticket, results)) = self.discovery.ready.as_ref()
            && ticket.current(self)
        {
            let original = ticket.clone();
            let picker = Picker::make(results.clone());
            if let Some(picker) = picker {
                #[cfg(all(test, feature = "qa-fixtures"))]
                let command = if self.fixture_no_io {
                    self.discovery.menu_selection.take().unwrap_or_else(|| {
                        assert!(
                            std::env::var_os("OBTAINIUM_QA_SHOW_DISCOVERY").is_some(),
                            "fixture must supply a menu choice"
                        );
                        picker.popup(self.window, self.h(SEARCH_GITHUB))
                    })
                } else {
                    picker.popup(self.window, self.h(SEARCH_GITHUB))
                };
                #[cfg(not(all(test, feature = "qa-fixtures")))]
                let command = picker.popup(self.window, self.h(SEARCH_GITHUB));
                // The modal menu can pump messages. Check the same input
                // again before staging an exact repository for review.
                if original.current(self) {
                    picker.choose(self, command);
                }
            } else {
                self.banner = "Could not display the GitHub search results.".into();
                self.refresh_actions();
            }
            return;
        }
        if let Some(reason) = self.discovery.hold_message(Instant::now()) {
            self.banner = reason.into();
            self.refresh_actions();
            return;
        }
        let input = control_text(self.h(INPUT));
        let query = match Query::parse(&input) {
            Ok(query) => query,
            Err(error) => {
                self.banner = error.into();
                self.refresh_actions();
                return;
            }
        };
        #[cfg(all(test, feature = "qa-fixtures"))]
        let transport: Transport = if self.fixture_no_io {
            self.discovery
                .transport
                .take()
                .expect("discovery tests must supply authored transport")
        } else {
            Box::new(discovery::search_public)
        };
        #[cfg(not(all(test, feature = "qa-fixtures")))]
        let transport: Transport = Box::new(discovery::search_public);
        let (tx, rx) = mpsc::channel();
        let target = self.window as usize;
        let worker = std::thread::Builder::new()
            .name("github-source-search".into())
            .spawn(move || {
                let result = transport(&query);
                let _ = tx.send(result);
                unsafe {
                    PostMessageW(target as HWND, WORK_READY, 0, 0);
                }
            });
        if worker.is_ok() {
            self.discovery.ready = None;
            self.discovery.pending = Some((
                Ticket {
                    revision: Arc::clone(&self.discovery.revision),
                    input,
                },
                rx,
            ));
            self.banner = "Searching public GitHub repositories…".into();
        } else {
            self.banner = "Could not start GitHub search.".into();
        }
        self.refresh_actions();
    }

    pub(super) fn poll_search(&mut self) {
        let Some((ticket, rx)) = self.discovery.pending.as_ref() else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(reply) => Some(reply),
            Err(mpsc::TryRecvError::Disconnected) => None,
            Err(mpsc::TryRecvError::Empty) => return,
        };
        let current = ticket.current(self);
        let Some((ticket, _)) = self.discovery.pending.take() else {
            return;
        };
        match result {
            Some(SearchReply { outcome, hold }) => {
                // A previous query still spent quota even if its result can
                // no longer be shown for the current input.
                if let Some(wait) = hold {
                    self.discovery.adopt_hold(wait);
                }
                if current {
                    match outcome {
                        Ok(report) => {
                            let candidates = report.candidates.len();
                            self.banner = if candidates == 0 {
                                if report.partial() {
                                    "No FOSS candidates on this partial GitHub search page.".into()
                                } else {
                                    "No matching FOSS candidates on the GitHub search page.".into()
                                }
                            } else {
                                format!(
                                    "Found {candidates} FOSS candidate(s). Open Search results to review."
                                )
                            };
                            self.discovery.ready = Some((ticket, report));
                        }
                        Err(SearchError::Transport(error)) => self.banner = error.to_string(),
                        Err(SearchError::Response(error)) => self.banner = error.into(),
                    }
                } else {
                    self.banner =
                        "Search input changed. Results from the previous query were not used."
                            .into();
                }
            }
            None => self.banner = "GitHub search stopped before finishing.".into(),
        }
        self.refresh_actions();
    }
}

#[cfg(all(test, feature = "qa-fixtures"))]
mod fixture;

//! An offline, one-selection controller for the Material detail projection.
//! It owns no transport or installer. A painted-row hit selects a source;
//! a separately started check can update the card only while that exact
//! source/rule context and that check are still current.
use super::{
    AppCard, inspect,
    library::{Frame, Hit, Selection},
};
use crate::{
    Repo, Tracked,
    age_preferences::Preferences,
    compat::Device,
    foreground_release::ForegroundRelease,
    release_binding::{Reply, SourceScope},
};
use std::{sync::Arc, time::SystemTime};

fn unique<'a>(repo: &Repo, tracked: &'a [Tracked]) -> Option<&'a Tracked> {
    let mut matching = tracked.iter().filter(|item| &item.repo == repo);
    let item = matching.next()?;
    matching.next().is_none().then_some(item)
}

#[derive(Clone)]
pub struct Check(Arc<SourceScope>);

#[derive(Default)]
pub struct Detail {
    selection: Option<Selection>,
    current: Option<Check>,
    reply: Option<Reply<ForegroundRelease>>,
}

impl Detail {
    fn clear_check(&mut self) {
        self.current = None;
        self.reply = None;
    }

    /// The retained row, as of the last reconciliation.
    pub fn selected(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    pub fn select(&mut self, frame: &Frame, hit: &Hit, tracked: &[Tracked]) -> bool {
        let Some(selection) = frame
            .select(hit)
            .filter(|row| unique(&row.repo, tracked).is_some())
        else {
            return false;
        };
        if self
            .selection
            .as_ref()
            .is_none_or(|current| current.repo != selection.repo)
        {
            self.clear_check();
        }
        self.selection = Some(selection.clone());
        self.reconcile(frame, tracked);
        true
    }

    /// Call whenever the rendered rows or tracked data change. Once a check
    /// is lost, later restoring a row or its settings must not revive it.
    pub fn reconcile(&mut self, frame: &Frame, tracked: &[Tracked]) {
        let Some(previous) = self.selection.take() else {
            return;
        };
        let current = frame
            .reconcile(&previous)
            .and_then(|position| frame.hit(position))
            .and_then(|hit| frame.select(&hit));
        let Some((selection, app)) =
            current.and_then(|row| unique(&row.repo, tracked).map(|app| (row, app)))
        else {
            self.clear_check();
            return;
        };
        if self
            .current
            .as_ref()
            .is_some_and(|check| !check.0.matches(app))
        {
            self.clear_check();
        }
        self.selection = Some(selection.clone());
    }

    pub fn start(&mut self, frame: &Frame, tracked: &[Tracked]) -> Option<Check> {
        self.reconcile(frame, tracked);
        let app = unique(&self.selection.as_ref()?.repo, tracked)?;
        let check = Check(Arc::new(SourceScope::new(app)));
        self.reply = None;
        self.current = Some(check.clone());
        Some(check)
    }

    pub fn finish(
        &mut self,
        frame: &Frame,
        tracked: &[Tracked],
        check: &Check,
        reply: Reply<ForegroundRelease>,
    ) -> bool {
        self.reconcile(frame, tracked);
        let Some((current, app)) = self.current.as_ref().zip(
            self.selection
                .as_ref()
                .and_then(|row| unique(&row.repo, tracked)),
        ) else {
            return false;
        };
        if !Arc::ptr_eq(&check.0, &current.0)
            || self.reply.is_some()
            || reply.for_source(app).is_none()
        {
            return false;
        }
        self.reply = Some(reply);
        true
    }

    pub fn card(
        &mut self,
        frame: &Frame,
        tracked: &[Tracked],
        device: &Device,
        age: Option<&Arc<Preferences>>,
        now: SystemTime,
    ) -> Option<AppCard> {
        self.reconcile(frame, tracked);
        let app = unique(&self.selection.as_ref()?.repo, tracked)?;
        let mut card = inspect(app, self.reply.as_ref(), device, age, now);
        if self.current.is_some() && self.reply.is_none() {
            card.latest = "Latest: Checking".into();
            card.notes = "Waiting for this source's release check.".into();
        }
        Some(card)
    }
}

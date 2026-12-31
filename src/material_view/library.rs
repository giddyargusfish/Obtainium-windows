//! Offline Material selection contract. Screen coordinates may identify a row
//! only in the exact frame that was painted. A retained selection follows a
//! repository identity, never the current occupant of an old row index.
use crate::{
    Repo, Tracked,
    view::{self, Collapsed, GroupKey, ReleaseFacts, Settings},
};
use std::{collections::HashSet, sync::Arc};

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Selection {
    pub repo: Repo,
    pub group: Option<GroupKey>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Row {
    Header {
        group: GroupKey,
        label: String,
        count: usize,
        collapsed: bool,
    },
    App(Selection),
}

#[derive(Clone)]
pub struct Hit {
    frame: Arc<()>,
    position: usize,
}

pub struct Frame {
    ticket: Arc<()>,
    rows: Vec<Row>,
    matching_sources: usize,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Error {
    AmbiguousSource,
}

impl Frame {
    pub fn build(
        tracked: &[Tracked],
        filter: &str,
        settings: Settings,
        collapsed: &Collapsed,
        facts: impl Fn(&Tracked) -> ReleaseFacts,
    ) -> Result<Self, Error> {
        let mut seen = HashSet::with_capacity(tracked.len());
        if tracked.iter().any(|app| !seen.insert(app.repo.key())) {
            return Err(Error::AmbiguousSource);
        }
        let view::Rows {
            visible_apps,
            mut rows,
        } = view::layout(tracked, filter, settings, facts);
        collapsed.hide_closed_rows(settings.group, &mut rows);
        let rows = rows
            .into_iter()
            .map(|row| match row {
                view::Row::App { index, group } => Row::App(Selection {
                    repo: tracked[index].repo.clone(),
                    group,
                }),
                view::Row::Header {
                    key,
                    name,
                    count,
                    collapsed,
                } => Row::Header {
                    group: key,
                    label: name,
                    count,
                    collapsed,
                },
            })
            .collect();
        Ok(Self {
            ticket: Arc::new(()),
            rows,
            matching_sources: visible_apps,
        })
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Includes sources in collapsed groups, but counts each source once.
    pub fn matching_sources(&self) -> usize {
        self.matching_sources
    }

    pub fn hit(&self, position: usize) -> Option<Hit> {
        self.rows.get(position)?;
        Some(Hit {
            frame: Arc::clone(&self.ticket),
            position,
        })
    }

    pub fn select(&self, target: &Hit) -> Option<&Selection> {
        if !Arc::ptr_eq(&self.ticket, &target.frame) {
            return None;
        }
        match self.rows.get(target.position)? {
            Row::App(selection) => Some(selection),
            Row::Header { .. } => None,
        }
    }

    /// Prefer the original visible occurrence. If only a different category
    /// remains visible, follow the same source there. Never follow its label.
    pub fn reconcile(&self, previous: &Selection) -> Option<usize> {
        let mut positions = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| match row {
                Row::App(source) if source.repo == previous.repo => Some((i, &source.group)),
                _ => None,
            });
        let first = positions.next()?;
        if first.1 == &previous.group {
            return Some(first.0);
        }
        positions
            .find_map(|(i, group)| (group == &previous.group).then_some(i))
            .or(Some(first.0))
    }
}

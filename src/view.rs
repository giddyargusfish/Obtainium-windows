//! Local presentation preferences change how tracked sources are shown only.
//! The list rows map to the same underlying app records, even in many groups.
use crate::{Tracked, organization::terms};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Name,
    Author,
    Added,
    ReleaseDate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    #[default]
    None,
    Category,
    Source,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub sort: Sort,
    pub group: Group,
    pub descending: bool,
    pub changed_first: bool,
    pub unlinked_last: bool,
    pub collapse_groups_on_startup: bool,
}

const FILE: &str = "list-view.json";

impl Settings {
    pub fn read(folder: &Path) -> Result<Self, String> {
        let file = match File::open(folder.join(FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("Could not open list-view settings: {error}")),
        };
        let mut bytes = Vec::new();
        file.take(4097)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Could not read list-view settings: {error}"))?;
        if bytes.len() > 4096 {
            return Err("List-view settings are too large.".into());
        }
        serde_json::from_slice(&bytes).map_err(|_| "List-view settings are not recognized.".into())
    }

    pub fn write(self, folder: &Path) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(&self)
            .map_err(|e| format!("Could not encode list-view settings: {e}"))?;
        crate::replace_config(&folder.join(FILE), &data)
            .map_err(|e| format!("Could not save list-view settings: {e}"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GroupKey {
    Named(String),
    Uncategorized,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Header {
        key: GroupKey,
        name: String,
        count: usize,
        collapsed: bool,
    },
    App {
        index: usize,
        group: Option<GroupKey>,
    },
}

impl Row {
    pub fn app_index(&self) -> Option<usize> {
        match self {
            Self::App { index, .. } => Some(*index),
            Self::Header { .. } => None,
        }
    }

    pub fn header_key(&self) -> Option<&GroupKey> {
        match self {
            Self::Header { key, .. } => Some(key),
            Self::App { .. } => None,
        }
    }

    pub fn group(&self) -> Option<&GroupKey> {
        match self {
            Self::App { group, .. } => group.as_ref(),
            Self::Header { .. } => None,
        }
    }
}

#[derive(Default)]
pub struct ReleaseFacts {
    pub date: String,
    pub tag_changed: bool,
}

pub struct Rows {
    pub visible_apps: usize,
    pub rows: Vec<Row>,
}

/// Session-only presentation. Each grouping mode has its own key space.
#[derive(Debug, Default)]
pub struct Collapsed {
    categories: HashSet<GroupKey>,
    sources: HashSet<GroupKey>,
}

impl Collapsed {
    fn groups_mut(&mut self, mode: Group) -> Option<&mut HashSet<GroupKey>> {
        match mode {
            Group::Category => Some(&mut self.categories),
            Group::Source => Some(&mut self.sources),
            Group::None => None,
        }
    }

    pub fn toggle(&mut self, mode: Group, key: GroupKey) {
        if let Some(groups) = self.groups_mut(mode)
            && !groups.remove(&key)
        {
            groups.insert(key);
        }
    }

    pub fn close_all(&mut self, mode: Group, rows: &[Row]) {
        if let Some(groups) = self.groups_mut(mode) {
            groups.extend(rows.iter().filter_map(Row::header_key).cloned());
        }
    }

    /// Apply after using the full, filtered rows to reconcile source marks.
    /// This hides display occurrences only, not matching source identities.
    pub fn hide_closed_rows(&self, mode: Group, rows: &mut Vec<Row>) {
        let groups = match mode {
            Group::Category => &self.categories,
            Group::Source => &self.sources,
            Group::None => return,
        };
        if groups.is_empty() {
            return;
        }
        let mut hidden = false;
        rows.retain_mut(|row| match row {
            Row::Header { key, collapsed, .. } => {
                hidden = groups.contains(key);
                *collapsed = hidden;
                true
            }
            Row::App { .. } => !hidden,
        });
    }
}

#[derive(Debug, Default)]
pub struct Marks(HashSet<String>);

impl Marks {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn contains(&self, key: &str) -> bool {
        self.0.contains(key)
    }

    /// Marks belong to source identities, never to a display row or header.
    pub fn toggle_row(&mut self, rows: &[Row], row: usize, tracked: &[Tracked]) -> bool {
        let Some(source) = rows
            .get(row)
            .and_then(Row::app_index)
            .and_then(|i| tracked.get(i))
        else {
            return false;
        };
        let key = source.repo.key();
        if !self.0.remove(&key) {
            self.0.insert(key);
        }
        true
    }

    pub fn prune_hidden(&mut self, rows: &[Row], tracked: &[Tracked]) {
        let visible: HashSet<_> = rows
            .iter()
            .filter_map(Row::app_index)
            .filter_map(|i| tracked.get(i))
            .map(|app| app.repo.key())
            .collect();
        self.0.retain(|key| visible.contains(key));
    }

    pub fn selected<'a>(&self, tracked: &'a [Tracked]) -> impl Iterator<Item = &'a Tracked> {
        let mut seen = HashSet::new();
        tracked.iter().filter(move |item| {
            let key = item.repo.key();
            self.0.contains(&key) && seen.insert(key)
        })
    }
}

pub fn find_app_row(rows: &[Row], index: usize, group: Option<&GroupKey>) -> Option<usize> {
    let same_app = |r: &&Row| r.app_index() == Some(index);
    group
        .and_then(|group| {
            rows.iter()
                .enumerate()
                .find(|(_, row)| same_app(row) && row.group() == Some(group))
                .map(|(i, _)| i)
        })
        .or_else(|| rows.iter().position(|row| same_app(&row)))
}

fn date(value: &str) -> Option<&str> {
    let a = value.as_bytes();
    (a.len() == 10
        && a[4] == b'-'
        && a[7] == b'-'
        && a.iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 4 | 7) || b.is_ascii_digit()))
    .then_some(value)
}

fn optional_cmp(a: Option<&str>, b: Option<&str>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if descending => b.cmp(a),
        (Some(a), Some(b)) => a.cmp(b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

pub fn layout(
    tracked: &[Tracked],
    filter: &str,
    settings: Settings,
    facts: impl Fn(&Tracked) -> ReleaseFacts,
) -> Rows {
    let query = terms(filter);
    let mut listed: Vec<_> = tracked
        .iter()
        .enumerate()
        .filter(|(_, app)| query.is_empty() || app.labels.search_matches(&app.repo.key(), &query))
        .map(|(i, app)| {
            let title = if app.labels.name.is_empty() {
                app.repo.display_title()
            } else {
                app.labels.name.clone()
            };
            let release = facts(app);
            let priority = (
                !app.pinned,
                settings.unlinked_last && app.installed.is_none(),
                settings.changed_first && !release.tag_changed,
            );
            (
                i,
                priority,
                app,
                title.to_lowercase(),
                app.labels.author.to_lowercase(),
                release,
            )
        })
        .collect();
    let directed = |ordering: Ordering| {
        if settings.descending {
            ordering.reverse()
        } else {
            ordering
        }
    };
    listed.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| match settings.sort {
                Sort::Name => directed((&a.3, &a.4).cmp(&(&b.3, &b.4))),
                Sort::Author => optional_cmp(
                    (!a.4.is_empty()).then_some(a.4.as_str()),
                    (!b.4.is_empty()).then_some(b.4.as_str()),
                    settings.descending,
                )
                .then_with(|| directed(a.3.cmp(&b.3))),
                Sort::Added => directed(a.0.cmp(&b.0)),
                Sort::ReleaseDate => {
                    optional_cmp(date(&a.5.date), date(&b.5.date), settings.descending)
                }
            })
            .then(a.0.cmp(&b.0))
    });
    let visible_apps = listed.len();
    if settings.group == Group::None {
        return Rows {
            visible_apps,
            rows: listed
                .into_iter()
                .map(|(index, ..)| Row::App { index, group: None })
                .collect(),
        };
    }
    let mut groups = BTreeMap::<GroupKey, (String, Vec<usize>)>::new();
    for (index, _, app, ..) in listed {
        let mut add = |key, label| {
            groups
                .entry(key)
                .or_insert_with(|| (label, vec![]))
                .1
                .push(index)
        };
        match settings.group {
            Group::Source => {
                let host = app.repo.forge().host();
                add(GroupKey::Named(host.to_lowercase()), host.to_owned());
            }
            Group::Category if app.labels.categories.is_empty() => {
                add(GroupKey::Uncategorized, "Uncategorized".into())
            }
            Group::Category => {
                for name in &app.labels.categories {
                    add(GroupKey::Named(name.to_lowercase()), name.clone());
                }
            }
            Group::None => (),
        }
    }
    let mut rows = Vec::new();
    for (group, (title, list)) in groups {
        rows.push(Row::Header {
            key: group.clone(),
            name: title,
            count: list.len(),
            collapsed: false,
        });
        rows.extend(list.into_iter().map(|index| Row::App {
            index,
            group: Some(group.clone()),
        }));
    }
    Rows { visible_apps, rows }
}

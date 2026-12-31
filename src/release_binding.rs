//! A release reply belongs to one exact source and set of selection rules.
//! A package review additionally belongs to one current result and asset.
//! These checks do not verify a publisher, package, or installer.
use crate::{Asset, Repo, Tracked, release_options::ReleaseOptions};
use std::sync::Arc;

pub struct SourceScope {
    repo: Repo,
    options: ReleaseOptions,
}

impl SourceScope {
    pub fn new(app: &Tracked) -> Self {
        Self {
            repo: app.repo.clone(),
            options: app.options.clone(),
        }
    }

    pub fn key(&self) -> String {
        self.repo.key()
    }

    pub fn matches(&self, app: &Tracked) -> bool {
        self.repo == app.repo && self.options == app.options
    }
}

pub struct Reply<T> {
    scope: SourceScope,
    ticket: Arc<()>,
    value: Result<T, String>,
}

impl<T> Reply<T> {
    pub fn new(scope: SourceScope, value: Result<T, String>) -> Self {
        Self {
            scope,
            value,
            ticket: Arc::new(()),
        }
    }

    pub fn for_source(&self, app: &Tracked) -> Option<&Result<T, String>> {
        self.scope.matches(app).then_some(&self.value)
    }

    pub fn start_review(&self, app: &Tracked, position: usize, asset: Asset) -> Option<Review> {
        if app.track_only || app.options.track_tags || !self.for_source(app)?.is_ok() {
            return None;
        }
        Some(Review {
            source: app.clone(),
            ticket: Arc::clone(&self.ticket),
            position,
            asset,
        })
    }
}

pub struct Review {
    source: Tracked,
    ticket: Arc<()>,
    position: usize,
    asset: Asset,
}

impl Review {
    pub fn key(&self) -> String {
        self.source.repo.key()
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn matches<T>(&self, app: &Tracked, reply: &Reply<T>, asset: &Asset) -> bool {
        &self.source == app && Arc::ptr_eq(&self.ticket, &reply.ticket) && self.asset == *asset
    }
}

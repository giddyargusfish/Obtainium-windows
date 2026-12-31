//! Local, explicit clipboard write of exact publisher URLs only.
use super::*;
use obtainium_windows::Forge;
use windows_sys::Win32::System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT};

const MAX_BYTES: usize = 256 * 1024;
const NO_ROWS: &str = "Select a source, or mark the sources you want to copy.";
const NO_PUBLIC_PROOF: &str = "Nothing copied. Each selected source needs a supported public URL and open-source license evidence. Check the source or change the selection.";

struct Batch {
    text: String,
    count: usize,
}

impl Ui {
    fn source_url_batch(&self) -> Result<Batch, &'static str> {
        if self.install.is_some()
            || self.pending.is_some()
            || self.background_worker.is_some()
            || self.installed_lookup.is_some()
            || self.choosing_installed
            || self.editing_rule.is_some()
            || self.showing_background
        {
            return Err("Source URLs can't be copied from the current view.");
        }
        let one = if self.marks.is_none() {
            // Read the visible control at the action boundary, not the last
            // cached selection. A group header and a stale index are not apps.
            selected(self.h(APPS))
                .and_then(|row| self.app_rows.get(row))
                .and_then(Row::app_index)
                .and_then(|i| self.tracked.get(i))
        } else {
            None
        };
        let mut rows = one.into_iter().chain(
            self.marks
                .iter()
                .flat_map(|marks| marks.selected(&self.tracked)),
        );
        let mut result = Batch {
            text: String::new(),
            count: 0,
        };
        rows.try_for_each(|app| {
            let url = source_link::shareable_url(&app.repo).ok_or(NO_PUBLIC_PROOF)?;
            // A recognizable forge hostname is not evidence that a repository
            // is public. Curated publisher URLs are fixed; otherwise require
            // the exact row's accepted anonymous, license-backed check.
            let curated = matches!(
                app.repo.forge(),
                Forge::Gimp | Forge::Vlc | Forge::Krita | Forge::Blender
            );
            if !curated
                && self
                    .visible_release(app)
                    .is_none_or(|(check, _)| check.license.is_none())
            {
                return Err(NO_PUBLIC_PROOF);
            }
            if result.text.len() + url.len() + 2 > MAX_BYTES {
                return Err("Nothing copied. Select fewer sources and try again.");
            }
            if result.count > 0 {
                result.text.push_str("\r\n");
            }
            result.text.push_str(&url);
            result.count += 1;
            Ok(())
        })?;
        if self
            .marks
            .as_ref()
            .is_some_and(|marks| marks.len() != result.count)
        {
            return Err("Nothing copied. The marked sources changed; review the selection.");
        }
        (result.count != 0).then_some(result).ok_or(NO_ROWS)
    }

    pub(super) fn copy_source_urls(&mut self) {
        self.copy_source_urls_with(copy_unicode_text);
    }

    fn copy_source_urls_with(
        &mut self,
        write: impl FnOnce(HWND, &str) -> Result<(), &'static str>,
    ) {
        self.banner = match self.source_url_batch().and_then(|batch| {
            write(self.window, &batch.text)?;
            Ok(batch.count)
        }) {
            Ok(1) => "Copied 1 source URL to the clipboard. Nothing was sent.".into(),
            Ok(count) => format!("Copied {count} source URLs to the clipboard. Nothing was sent."),
            Err(error) => error.into(),
        };
        self.refresh_actions();
    }
}

fn copy_unicode_text(owner: HWND, text: &str) -> Result<(), &'static str> {
    if text.is_empty() || text.contains('\0') || owner.is_null() {
        return Err("Nothing copied. The source text could not be prepared.");
    }
    let units = wide(text);
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, units.len() * std::mem::size_of::<u16>());
        if handle.is_null() {
            return Err("Nothing copied. The source text could not be prepared.");
        }
        let data = GlobalLock(handle).cast::<u16>();
        if data.is_null() {
            GlobalFree(handle);
            return Err("Nothing copied. The source text could not be prepared.");
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), data, units.len());
        SetLastError(ERROR_SUCCESS);
        if GlobalUnlock(handle) != 0 || GetLastError() != ERROR_SUCCESS {
            GlobalFree(handle);
            return Err("Nothing copied. The source text could not be prepared.");
        }
        if OpenClipboard(owner) == 0 {
            GlobalFree(handle);
            return Err("Nothing copied. The clipboard is busy; try again.");
        }
        let result = if EmptyClipboard() == 0 {
            Err("Nothing copied. Windows could not clear the clipboard.")
        } else if SetClipboardData(u32::from(CF_UNICODETEXT), handle).is_null() {
            Err(
                "Nothing copied. Windows cleared the old clipboard content but could not store the source URLs.",
            )
        } else {
            // On success, ownership has moved to Windows, even if CloseClipboard fails.
            Ok(())
        };
        if result.is_err() {
            GlobalFree(handle);
        }
        if CloseClipboard() == 0 && result.is_ok() {
            return Err(
                "Windows accepted the source URLs but did not confirm closing the clipboard.",
            );
        }
        result
    }
}

#[cfg(all(test, feature = "qa-fixtures"))]
mod fixture;

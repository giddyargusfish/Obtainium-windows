//! The Windows Task Scheduler definition for the opt-in background check, as
//! text. Nothing here registers, reads, changes or runs a task. The caller must
//! hold the user's consent before registering, and must read the task back and
//! `verify` it before saying that checks are on.
//!
//! The metered-connection preference has no task setting; the worker's own
//! guards enforce it. How Microsoft Windows rewrites a registered definition
//! has not been observed.
use super::{MIN_INTERVAL, Preferences};
use roxmltree::Node;

const NAMESPACE: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";
/// Not `--background-check`, which is one manual check with no schedule rules.
pub const ARGUMENT: &str = "--scheduled-check";
/// Task Scheduler's longest repetition interval, 31 days.
const MAX_MINUTES: u32 = 31 * 24 * 60;

/// What the one task this app owns for this user must say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    user_sid: String,
    executable: String,
    interval_minutes: u32,
    plugged_in_only: bool,
}

/// Why a definition read back from Windows is not the wanted one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mismatch {
    Unreadable,
    /// It does not run this app's check. Leave it alone.
    NotOurs,
    /// It runs a check from another location, such as an older copy.
    Moved,
    /// Ours, but this part differs.
    Changed(&'static str),
}

impl Task {
    pub fn new(preferences: Preferences, user_sid: &str, executable: &str) -> Result<Self, String> {
        let minutes = preferences
            .interval_minutes
            .ok_or("Background checks are off.")?;
        if u64::from(minutes) * 60 < MIN_INTERVAL || minutes > MAX_MINUTES {
            return Err("Choose an interval from 15 minutes to 31 days.".into());
        }
        if !account_sid(user_sid) {
            return Err("A task can only belong to a signed-in user account.".into());
        }
        if !local_program(executable) {
            return Err("The app must be an .exe on a local drive.".into());
        }
        Ok(Self {
            user_sid: user_sid.into(),
            executable: executable.into(),
            interval_minutes: minutes,
            plugged_in_only: preferences.plugged_in_only,
        })
    }

    /// The task's name, one per user account.
    pub fn name(&self) -> String {
        format!("Obtainium background check {}", self.user_sid)
    }

    /// `start` is the first run in local time, `YYYY-MM-DDTHH:MM:SS`.
    pub fn definition(&self, start: &str) -> Result<String, String> {
        if chrono::NaiveDateTime::parse_from_str(start, "%Y-%m-%dT%H:%M:%S").is_err()
            || start.len() != 19
        {
            return Err("Invalid first run time.".into());
        }
        let Self {
            user_sid,
            executable,
            interval_minutes,
            plugged_in_only,
        } = self;
        let executable = executable
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        Ok(format!(
            r#"<Task version="1.2" xmlns="{NAMESPACE}">
  <Triggers>
    <TimeTrigger>
      <Repetition>
        <Interval>PT{interval_minutes}M</Interval>
        <StopAtDurationEnd>false</StopAtDurationEnd>
      </Repetition>
      <StartBoundary>{start}</StartBoundary>
      <Enabled>true</Enabled>
    </TimeTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user_sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>{plugged_in_only}</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>{plugged_in_only}</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT10M</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{executable}</Command>
      <Arguments>{ARGUMENT}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
        ))
    }

    /// Check what decides who runs what, and when. An omitted setting counts as
    /// Task Scheduler's own default.
    pub fn verify(&self, definition: &str) -> Result<(), Mismatch> {
        if definition.len() > 64 * 1024 {
            return Err(Mismatch::Unreadable);
        }
        let xml = roxmltree::Document::parse(definition).map_err(|_| Mismatch::Unreadable)?;
        let task = xml.root_element();
        if !task.has_tag_name((NAMESPACE, "Task")) {
            return Err(Mismatch::Unreadable);
        }

        // Ownership first, so that a stranger's task is never called changed.
        let action = only(task, "Actions")
            .and_then(|actions| sole_child(actions, "Exec"))
            .ok_or(Mismatch::NotOurs)?;
        if value(action, "Arguments") != Some(ARGUMENT) {
            return Err(Mismatch::NotOurs);
        }
        let command = value(action, "Command").ok_or(Mismatch::NotOurs)?;
        let command = command.trim_matches('"');
        if !command.to_lowercase().ends_with(".exe") {
            return Err(Mismatch::NotOurs);
        }
        if command.to_lowercase() != self.executable.to_lowercase() {
            return Err(Mismatch::Moved);
        }

        let changed = |part| Err(Mismatch::Changed(part));
        let Some(principal) =
            only(task, "Principals").and_then(|list| sole_child(list, "Principal"))
        else {
            return changed("account");
        };
        if value(principal, "UserId") != Some(&self.user_sid)
            || value(principal, "GroupId").is_some()
            || value(principal, "LogonType") != Some("InteractiveToken")
        {
            return changed("account");
        }
        if value(principal, "RunLevel").is_some_and(|level| level != "LeastPrivilege")
            || child(principal, "RequiredPrivileges").is_some()
        {
            return changed("privileges");
        }
        let Some(trigger) = only(task, "Triggers").and_then(|list| sole_child(list, "TimeTrigger"))
        else {
            return changed("schedule");
        };
        let every = only(trigger, "Repetition");
        if every
            .and_then(|every| value(every, "Interval"))
            .and_then(seconds)
            != Some(u64::from(self.interval_minutes) * 60)
            || every.is_some_and(|every| child(every, "Duration").is_some())
            || child(trigger, "EndBoundary").is_some()
            || value(trigger, "StartBoundary").is_none()
        {
            return changed("schedule");
        }
        let Some(settings) = only(task, "Settings") else {
            return changed("settings");
        };
        let is = |node, name, default: &'static str, wanted: bool| {
            value(node, name).unwrap_or(default) == if wanted { "true" } else { "false" }
        };
        if !is(settings, "Enabled", "true", true) || !is(trigger, "Enabled", "true", true) {
            return changed("turned off");
        }
        let battery = self.plugged_in_only;
        if !is(settings, "DisallowStartIfOnBatteries", "true", battery)
            || !is(settings, "StopIfGoingOnBatteries", "true", battery)
        {
            return changed("battery rule");
        }
        if value(settings, "MultipleInstancesPolicy").unwrap_or("IgnoreNew") != "IgnoreNew"
            || !is(settings, "RunOnlyIfNetworkAvailable", "false", true)
            || !is(settings, "StartWhenAvailable", "false", true)
            || !is(settings, "Hidden", "false", false)
            || !is(settings, "WakeToRun", "false", false)
            || !is(settings, "RunOnlyIfIdle", "false", false)
            || value(settings, "ExecutionTimeLimit").and_then(seconds) != Some(600)
        {
            return changed("settings");
        }
        Ok(())
    }
}

fn child<'a>(node: Node<'a, 'a>, name: &'static str) -> Option<Node<'a, 'a>> {
    node.children().find(|c| c.has_tag_name((NAMESPACE, name)))
}

/// The child of that name, when there is exactly one.
fn only<'a>(node: Node<'a, 'a>, name: &'static str) -> Option<Node<'a, 'a>> {
    let mut found = node
        .children()
        .filter(|c| c.has_tag_name((NAMESPACE, name)));
    found.next().filter(|_| found.next().is_none())
}

/// The only element inside `node`, when it has that name.
fn sole_child<'a>(node: Node<'a, 'a>, name: &'static str) -> Option<Node<'a, 'a>> {
    let mut found = node.children().filter(Node::is_element);
    let first = found.next()?;
    (found.next().is_none() && first.has_tag_name((NAMESPACE, name))).then_some(first)
}

fn value<'a>(node: Node<'a, 'a>, name: &'static str) -> Option<&'a str> {
    only(node, name).map(|c| c.text().unwrap_or_default().trim())
}

/// The day, hour, minute and second forms of an ISO 8601 duration.
fn seconds(text: &str) -> Option<u64> {
    let mut rest = text.strip_prefix('P')?;
    let mut in_time = false;
    let mut total = 0u64;
    let mut parts = 0;
    let mut last = u64::MAX;
    while !rest.is_empty() {
        if !in_time && let Some(time) = rest.strip_prefix('T') {
            if time.is_empty() {
                return None;
            }
            (rest, in_time) = (time, true);
        }
        let end = rest.find(|c: char| !c.is_ascii_digit())?;
        let number: u64 = rest[..end].parse().ok()?;
        let unit = match (rest.as_bytes()[end], in_time) {
            (b'D', false) => 86_400,
            (b'H', true) => 3_600,
            (b'M', true) => 60,
            (b'S', true) => 1,
            _ => return None,
        };
        // Each unit once, largest first.
        if unit >= last {
            return None;
        }
        last = unit;
        total = total.checked_add(number.checked_mul(unit)?)?;
        parts += 1;
        rest = &rest[end + 1..];
    }
    (parts > 0).then_some(total)
}

/// A local, domain or Microsoft Entra user, never a service or group account.
fn account_sid(sid: &str) -> bool {
    let number = |part: &str| !part.is_empty() && part.len() <= 10 && part.parse::<u32>().is_ok();
    sid.strip_prefix("S-1-5-21-")
        .or_else(|| sid.strip_prefix("S-1-12-1-"))
        .is_some_and(|rest| rest.split('-').count() == 4 && rest.split('-').all(number))
}

fn local_program(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 7
        && path.len() <= 260
        && bytes[0].is_ascii_alphabetic()
        && &bytes[1..3] == b":\\"
        && path.to_ascii_lowercase().ends_with(".exe")
        && path[3..].split('\\').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with([' ', '.'])
                && !part.chars().any(|c| {
                    // `%` and `$(` are expanded by Task Scheduler.
                    c.is_control() || "<>:\"/|?*%$".contains(c)
                })
        })
}

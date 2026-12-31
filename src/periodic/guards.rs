//! Offline classification of passive Windows power and preferred-path network
//! hints. These hints do not identify the route to an individual publisher.
use super::{Conditions, Network};

const IPV4_INTERNET: u32 = 0x40;
const IPV6_INTERNET: u32 = 0x400;
const KNOWN_CONNECTIVITY: u32 = 0x773;
const UNRESTRICTED: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// Windows SYSTEM_POWER_STATUS ACLineStatus. Missing means API failure.
    pub ac_line_status: Option<u32>,
    /// Windows NLM_CONNECTIVITY. No publisher reachability implied.
    pub connectivity: Option<u32>,
    /// NLM_CONNECTION_COST for the preferred general Internet path.
    pub preferred_cost: Option<u32>,
}

impl Reading {
    pub fn conditions(self, check_in_progress: bool) -> Conditions {
        let has_internet = self.connectivity.is_some_and(|bits| {
            bits & !KNOWN_CONNECTIVITY == 0 && bits & (IPV4_INTERNET | IPV6_INTERNET) != 0
        });
        let network = if !has_internet {
            Network::OfflineOrUnknown
        } else if self.preferred_cost == Some(UNRESTRICTED) {
            Network::Unmetered
        } else {
            // Unknown API/flag, fixed/variable tariff, roaming, congestion
            // and any quota warning all fail the unmetered-only guard.
            Network::MeteredOrUnknownCost
        };
        let plugged_in = match self.ac_line_status {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        };
        Conditions {
            network,
            plugged_in,
            check_in_progress,
        }
    }
}

/// Read existing Windows status. Call from a dedicated worker, not the UI
/// thread. COM and status failures remain unknown. This does not check lock
/// ownership, invoke the worker, subscribe to events or contact a publisher.
#[cfg(windows)]
pub fn sample_windows() -> Reading {
    unsafe extern "C" {
        fn obtainium_guard_sample(sample: *mut u32);
    }
    let mut raw = [u32::MAX; 3];
    // The bridge writes only the documented three DWORDs in this buffer.
    unsafe { obtainium_guard_sample(raw.as_mut_ptr()) };
    let present = |value| (value != u32::MAX).then_some(value);
    Reading {
        ac_line_status: present(raw[0]),
        connectivity: present(raw[1]),
        preferred_cost: present(raw[2]),
    }
}

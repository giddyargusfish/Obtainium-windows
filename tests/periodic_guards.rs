use obtainium_windows::periodic::{Decision, Network, Preferences, decide, guards::Reading};

#[test]
fn local_only_unknown_and_failed_network_samples_do_not_count_as_internet() {
    for connectivity in [
        None,
        Some(0),
        Some(1),
        Some(0x20),
        Some(0x200),
        Some(0x80000400),
    ] {
        let reading = Reading {
            ac_line_status: Some(1),
            connectivity,
            preferred_cost: Some(1),
        };
        assert_eq!(reading.conditions(false).network, Network::OfflineOrUnknown);
    }
    for bits in [0x40, 0x400, 0x440, 0x460] {
        let reading = Reading {
            connectivity: Some(bits),
            preferred_cost: Some(1),
            ..Default::default()
        };
        assert_eq!(reading.conditions(false).network, Network::Unmetered);
    }
}

#[test]
fn only_exact_unrestricted_cost_with_known_ac_can_pass_both_guards() {
    let prefs = Preferences {
        interval_minutes: Some(60),
        unmetered_only: true,
        plugged_in_only: true,
        ..Default::default()
    };
    let exact = Reading {
        connectivity: Some(0x440),
        preferred_cost: Some(1),
        ac_line_status: Some(1),
    };
    for cost in [
        None,
        Some(0),
        Some(2),
        Some(4),
        Some(3),
        Some(8),
        Some(0x10001),
        Some(0x20001),
        Some(0x40001),
        Some(0x80001),
    ] {
        let reading = Reading {
            preferred_cost: cost,
            ..exact
        };
        assert_eq!(
            reading.conditions(false).network,
            Network::MeteredOrUnknownCost
        );
        assert_eq!(
            decide(prefs, reading.conditions(false), 1, None),
            Decision::NeedUnmetered
        );
    }
    for (raw, expected) in [
        (Some(0), Some(false)),
        (None, None),
        (Some(255), None),
        (Some(2), None),
    ] {
        let reading = Reading {
            ac_line_status: raw,
            ..exact
        };
        assert_eq!(reading.conditions(false).plugged_in, expected);
        assert_eq!(
            decide(prefs, reading.conditions(false), 1, None),
            Decision::NeedPower
        );
    }
    assert_eq!(
        decide(prefs, exact.conditions(false), 1, None),
        Decision::Run
    );
    assert_eq!(
        decide(prefs, exact.conditions(true), 1, None),
        Decision::Busy
    );
    assert_eq!(
        decide(Preferences::default(), exact.conditions(false), 1, None),
        Decision::Disabled
    );
}

#[cfg(windows)]
#[test]
fn windows_passive_bridge_returns_conservative_conditions_without_a_check() {
    use obtainium_windows::periodic::guards::sample_windows;
    let reading = std::thread::spawn(sample_windows).join().unwrap();
    let interpreted = reading.conditions(false);
    assert!(!interpreted.check_in_progress);
    if interpreted.network == Network::Unmetered {
        assert_eq!(reading.preferred_cost, Some(1));
        assert!(reading.connectivity.is_some_and(|bits| bits & 0x440 != 0));
    }
    if interpreted.plugged_in == Some(true) {
        assert_eq!(reading.ac_line_status, Some(1));
    }
    assert_eq!(
        decide(Preferences::default(), interpreted, 1, None),
        Decision::Disabled
    );
    eprintln!("Read-only Windows sample: {reading:?} -> {interpreted:?}");
}

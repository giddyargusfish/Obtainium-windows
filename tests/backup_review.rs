#![cfg(feature = "qa-fixtures")]

use obtainium_windows::{
    Forge, Repo, Tracked,
    source_link::{
        backup_review::{Error, Source, inspect},
        config_review::Disposition,
    },
};
use serde_json::json;

#[test]
fn audit_counts_existing_repeated_unsupported_and_unmapped_selection_without_values() {
    let app: Tracked =
        serde_json::from_value(json!({"repo": Repo::parse("qa/project").unwrap()})).unwrap();
    let before = serde_json::to_vec(&app).unwrap();
    let settings = json!({"trackOnly":true, "filterReleaseTitlesByRegEx":"PrivatePattern", "invertReleaseTitlesFilter":true,
        "apkFilterRegEx":"PrivatePattern", "github-creds":"SyntheticRedactedSecret", "PrivateOption":"PrivateValue"});
    let payload = json!({"schemaVersion":2, "settings":{"github-creds":"SyntheticRedactedSecret", "PrivateSetting":"PrivateValue"}, "PrivateEnvelope":"PrivateValue", "apps":[
        {"url":"https://github.com/QA/Project", "id":"camera.private.id", "name":"Private Name", "additionalSettings":settings.to_string(), "PrivateField":"PrivateValue"},
        {"url":"https://github.com/qa/project/releases", "additionalSettings":"{}"},
        {"url":"https://f-droid.org/packages/camera.private.id", "additionalSettings":"{}"},
        {"url":"https://codeberg.org/qa/project", "additionalSettings":"{}"}
    ]});
    let audit = inspect(payload.to_string().as_bytes(), std::slice::from_ref(&app)).unwrap();
    assert_eq!(
        audit
            .rows
            .iter()
            .map(|row| (row.position, row.source))
            .collect::<Vec<_>>(),
        [
            (1, Source::AlreadyTracked(Forge::GitHub)),
            (2, Source::Repeated(Forge::GitHub)),
            (3, Source::Unsupported),
            (4, Source::Recognized(Forge::Codeberg)),
        ]
    );
    assert_eq!(
        (
            audit.global_settings,
            audit.global_credentials,
            audit.unknown_envelope_fields
        ),
        (2, 1, 1)
    );
    assert_eq!(
        (audit.rows[0].unknown_fields, audit.rows[0].unknown_options),
        (1, 1)
    );
    for (field, disposition) in [
        ("Inverted release title filter", Disposition::RequiresReview),
        ("Release title or tag filter", Disposition::RequiresReview),
        ("APK filename filter", Disposition::AndroidOnly),
        ("Credential or request header field", Disposition::Redacted),
    ] {
        assert!(
            audit.rows[0]
                .findings
                .iter()
                .any(|entry| entry.field == field && entry.disposition == disposition)
        );
    }
    let out = format!("{audit:?}");
    for marker in [
        "Private",
        "camera.private.id",
        "SyntheticRedactedSecret",
        "github.com",
        "github-creds",
    ] {
        assert!(!out.contains(marker));
    }
    assert_eq!(serde_json::to_vec(&app).unwrap(), before);
}

#[test]
fn duplicate_envelope_source_and_global_keys_are_not_last_write_wins() {
    for raw in [
        r#"{"apps":[],"a\u0070ps":[]}"#,
        r#"{"apps":[{"url":"one","u\u0072l":"two"}]}"#,
        r#"{"apps":[],"settings":{"token":1,"t\u006fken":2}}"#,
        r#"{"apps":[null]}"#,
        r#"{"settings":null}"#,
    ] {
        assert_eq!(inspect(raw.as_bytes(), &[]), Err(Error::InvalidOrAmbiguous));
    }
}

#[test]
fn unsafe_settings_blob_marks_the_row_without_dropping_other_findings() {
    let raw = r#"{"schemaVersion":2,"apps":[
        {"url":"https://github.com/example/test","additionalSettings":"{\"trackOnly\":true,\"trackOnly\":false}"},
        {"url":"https://github.com/example/other","additionalSettings":{"trackOnly":true}},
        {"url":"https://github.com/example/no-settings"},
        {"url":"https://github.com/example/disambiguated","additionalSettings":"{\"invertReleaseTitlesFilter\":false}"}
    ]}"#;
    let audit = inspect(raw.as_bytes(), &[]).unwrap();
    assert_eq!(audit.rows.len(), 4);
    assert!(audit.rows[..3].iter().all(
        |row| row.findings.len() == 1 && row.findings[0].disposition == Disposition::WrongType
    ));
    assert_eq!(
        audit.rows[3].findings[0].disposition,
        Disposition::DefaultOrEmpty
    );
}

#[test]
fn bounds_and_formats_do_not_silently_downgrade() {
    for raw in [
        r#"{"schemaVersion":3,"apps":[]}"#,
        r#"{"schemaVersion":0,"apps":[]}"#,
        r#"{"obtainiumWindows":1,"apps":[]}"#,
        r#"{"obtainiumWindowsNative":1,"apps":[]}"#,
    ] {
        assert_eq!(inspect(raw.as_bytes(), &[]), Err(Error::UnsupportedFormat));
    }
    assert_eq!(
        inspect(&vec![b' '; 2 * 1024 * 1024 + 1], &[]),
        Err(Error::TooLarge)
    );
    let too_many_rows = format!("[{}]", vec!["{}"; 2049].join(","));
    assert_eq!(
        inspect(too_many_rows.as_bytes(), &[]),
        Err(Error::InvalidOrAmbiguous)
    );
    assert!(
        inspect(br#"[{"url":"https://github.com/example/legacy"}]"#, &[])
            .unwrap()
            .rows[0]
            .findings
            .is_empty()
    );
    assert!(
        inspect(br#"{"apps":[],"settings":null}"#, &[])
            .unwrap()
            .rows
            .is_empty()
    );
}

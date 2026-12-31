#![cfg(feature = "qa-fixtures")]
use obtainium_windows::source_link::{
    self,
    config_review::{Disposition, Error, Source, review},
};
use obtainium_windows::{Forge, Repo, Tracked};
use serde_json::json;

fn encode(input: &str) -> String {
    input
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}
fn link(value: &str) -> String {
    format!("obtainium://app/{}", encode(value))
}

#[test]
fn pinned_single_config_envelopes_report_every_field_without_retaining_values() {
    let app: Tracked =
        serde_json::from_value(json!({"repo": Repo::parse("qa/project").unwrap()})).unwrap();
    let before = serde_json::to_vec(&app).unwrap();
    let settings = json!({
        "trackOnly":true,
        "includePrereleases":false,
        "fallbackToOlderReleases":true,
        "filterReleaseTitlesByRegEx":"SyntheticPatternNeverRetained",
        "apkFilterRegEx":"SyntheticAndroidFilterNeverRetained",
        "requestHeader":{"Authorization":"SyntheticCredentialNeverRetained"},
        "versionDetection":"SyntheticVersionModeNeverRetained",
        "useLatestAssetDateAsReleaseDate": true,
        "SyntheticUnknownKeyNeverRetained": "SyntheticUnknownValueNeverRetained"
    });
    let data = json!({
        "id":"synthetic.android.app", "url":"https://github.com/QA/Project", "name":"SyntheticPrivateNameNeverRetained",
        "author":"SyntheticPrivateAuthorNeverRetained", "preferredApkIndex":0,
        "additionalSettings":settings.to_string(), "overrideSource":"SyntheticOverrideNeverRetained", "unknownTop":123
    }).to_string();
    let direct = link(&data);
    let wrapper = format!("https://apps.obtainium.imranr.dev/redirect?r={direct}");
    let wrapped_encoded = format!(
        "https://apps.obtainium.imranr.dev/redirect?r={}",
        encode(&direct)
    );
    let query = format!("obtainium://app/?url={}", encode(&data));
    for raw in [direct, wrapper, wrapped_encoded, query] {
        let audit = review(&raw, std::slice::from_ref(&app)).unwrap();
        assert_eq!(
            audit.source,
            Source::Supported {
                forge: Forge::GitHub,
                exact_existing: true
            }
        );
        assert_eq!(audit.unrecognized_root_fields, 1);
        assert_eq!(audit.unrecognized_settings, 1);
        assert_eq!(audit.fields.len(), 13);
        for (field, disposition) in [
            ("Android app ID", Disposition::AndroidOnly),
            ("Android source override", Disposition::Unmapped),
            ("Track releases only", Disposition::WindowsAnalogue),
            ("Preferred APK index", Disposition::AndroidOnly),
            ("APK filename filter", Disposition::AndroidOnly),
            ("Release title or tag filter", Disposition::RequiresReview),
            ("Credential or request header field", Disposition::Redacted),
            ("Asset date as release date", Disposition::Unmapped),
        ] {
            assert!(
                audit
                    .fields
                    .iter()
                    .any(|entry| entry.field == field && entry.disposition == disposition)
            );
        }
        let out = format!("{audit:?}");
        for token in [
            "NeverRetained",
            "synthetic.android",
            "github.com",
            "unknownTop",
            "Authorization",
        ] {
            assert!(!out.contains(token));
        }
        // The ordinary Add flow remains deliberately unable to apply a config.
        assert_eq!(
            source_link::review(&raw),
            Some(Err(source_link::Error::UnsupportedAction))
        );
    }
    assert_eq!(serde_json::to_vec(&app).unwrap(), before);
}

#[test]
fn rejects_ambiguous_or_overlarge_input_and_redacts_invalid_source() {
    let minimal = r#"{"url":"https://github.com/qa/ok","additionalSettings":"{}"}"#;
    for object in [
        r#"{"url":"one","u\u0072l":"two","additionalSettings":"{}"}"#,
        r#"{"url":"one","additionalSettings":"{\"trackOnly\":true,\"trackOnly\":false}"}"#,
        r#"{"url":"one","additionalSettings":{"trackOnly":true}}"#,
        r#"[{"url":"one","additionalSettings":"{}"}]"#,
        r#"{"url":"one","additionalSettings":"[true,false]"}"#,
    ] {
        assert_eq!(review(&link(object), &[]), Err(Error::InvalidObject));
    }
    let direct = link(minimal);
    for raw in [
        direct.replace("//app/", "//apps/"),
        direct.replace("//app/", "//refresh/"),
        format!("https://apps.obtainium.imranr.dev/redirect?r={direct}&r={direct}"),
        format!("https://unknown.invalid/redirect?r={direct}"),
        format!(
            "obtainium://app/?url={}&url={}",
            encode(minimal),
            encode(minimal)
        ),
        format!("obtainium://app/%{}", "x".repeat(13 * 1024)),
        format!("{direct}#unexpected"),
    ] {
        assert!(review(&raw, &[]).is_err());
    }
    let private = link(
        r#"{"url":"https://synthetic-secret@github.com/qa/project","additionalSettings":"{\"trackOnly\":\"yes\"}"}"#,
    );
    let audit = review(&private, &[]).unwrap();
    assert_eq!(audit.source, Source::Unsupported);
    assert_eq!(audit.fields[0].disposition, Disposition::WrongType);
    assert!(!format!("{audit:?}").contains("synthetic-secret"));
}

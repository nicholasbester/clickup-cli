use clickup_cli::output::{
    compact_items, flatten_field, flatten_field_compact, flatten_value, format_timestamp_ms,
    is_date_like_field, OutputConfig, TsStyle,
};
use serde_json::json;

#[test]
fn test_flatten_null() {
    assert_eq!(flatten_value(None), "-");
    assert_eq!(flatten_value(Some(&json!(null))), "-");
}

#[test]
fn test_flatten_string() {
    assert_eq!(flatten_value(Some(&json!("hello"))), "hello");
}

#[test]
fn test_flatten_number() {
    assert_eq!(flatten_value(Some(&json!(42))), "42");
}

#[test]
fn test_flatten_bool() {
    assert_eq!(flatten_value(Some(&json!(true))), "true");
}

#[test]
fn test_flatten_status_object() {
    let val = json!({"status": "in progress", "color": "#abc"});
    assert_eq!(flatten_value(Some(&val)), "in progress");
}

#[test]
fn test_flatten_priority_object() {
    let val = json!({"priority": "high", "color": "#red"});
    assert_eq!(flatten_value(Some(&val)), "high");
}

#[test]
fn test_flatten_assignees_array() {
    let val = json!([{"username": "Nick"}, {"username": "Bob"}]);
    assert_eq!(flatten_value(Some(&val)), "Nick, Bob");
}

#[test]
fn test_flatten_empty_array() {
    let val = json!([]);
    assert_eq!(flatten_value(Some(&val)), "-");
}

#[test]
fn test_flatten_object_with_name() {
    let val = json!({"name": "My Space", "id": "123"});
    assert_eq!(flatten_value(Some(&val)), "My Space");
}

#[test]
fn test_output_config_parses_fields() {
    let config = OutputConfig::from_cli("table", &Some("id, name, status".into()), false, false);
    assert_eq!(
        config.fields,
        Some(vec![
            "id".to_string(),
            "name".to_string(),
            "status".to_string()
        ])
    );
}

#[test]
fn test_output_config_no_fields() {
    let config = OutputConfig::from_cli("json", &None, false, false);
    assert_eq!(config.fields, None);
}

#[test]
fn test_flatten_due_date_ms_timestamp() {
    // 2026-03-17 00:00:00 UTC as Unix ms = 1773705600000. Midnight is no
    // longer collapsed to a bare date; only `<field>_time: false` does that.
    let utc = jiff::tz::TimeZone::UTC;
    assert_eq!(
        format_timestamp_ms(1_773_705_600_000, false, TsStyle::Human, &utc).as_deref(),
        Some("2026-03-17 00:00")
    );
    assert_eq!(
        format_timestamp_ms(1_773_705_600_000, false, TsStyle::Machine, &utc).as_deref(),
        Some("2026-03-17T00:00:00Z")
    );
}

#[test]
fn timestamp_keeps_time_of_day_in_the_given_zone() {
    // 2026-03-09T22:30Z is 04:00 on 2026-03-10 at UTC+5:30 (#170: used to
    // print the UTC date 2026-03-09).
    let ist = jiff::tz::TimeZone::get("Asia/Kolkata").unwrap();
    assert_eq!(
        format_timestamp_ms(1_773_095_400_000, false, TsStyle::Human, &ist).as_deref(),
        Some("2026-03-10 04:00")
    );
    assert_eq!(
        format_timestamp_ms(1_773_095_400_000, false, TsStyle::Machine, &ist).as_deref(),
        Some("2026-03-10T04:00:00+05:30")
    );
    for style in [TsStyle::Human, TsStyle::Machine] {
        assert_eq!(
            format_timestamp_ms(1_773_095_400_000, true, style, &ist).as_deref(),
            Some("2026-03-10")
        );
    }
}

#[test]
fn machine_timestamps_disambiguate_dst_fall_back() {
    // 2026-11-01 01:30 happens twice in New York: 05:30Z (EDT) and 06:30Z
    // (EST). The machine form must tell them apart.
    let ny = jiff::tz::TimeZone::get("America/New_York").unwrap();
    let edt = format_timestamp_ms(1_793_511_000_000, false, TsStyle::Machine, &ny).unwrap();
    let est = format_timestamp_ms(1_793_514_600_000, false, TsStyle::Machine, &ny).unwrap();
    assert_eq!(edt, "2026-11-01T01:30:00-04:00");
    assert_eq!(est, "2026-11-01T01:30:00-05:00");
    // Sub-second precision survives so the value round-trips to Unix ms.
    let frac = format_timestamp_ms(1_793_511_000_123, false, TsStyle::Machine, &ny).unwrap();
    assert_eq!(frac, "2026-11-01T01:30:00.123-04:00");
}

#[test]
fn flatten_field_never_formats_ids_and_honours_date_only_flag() {
    // ID fields in the millisecond range stay as they are.
    let item = json!({
        "id": 1_773_095_400_000_i64,
        "parent_id": "1773095400000",
        "parentId": "1773095400000",
        "userid": 1_773_095_400_000_i64,
    });
    for f in ["id", "parent_id", "parentId", "userid"] {
        assert_eq!(flatten_field(&item, f), "1773095400000", "{f}");
        assert_eq!(flatten_field_compact(&item, f), "1773095400000", "{f}");
    }
    // `<field>_time: false` means date only; whatever the local zone, there
    // is no time-of-day part.
    let item = json!({"due_date": "1773095400000", "due_date_time": false});
    assert_eq!(flatten_field(&item, "due_date").len(), 10);
    assert_eq!(flatten_field_compact(&item, "due_date").len(), 10);
}

#[test]
fn numeric_values_are_timestamps_only_under_date_like_names() {
    let item = json!({"size": 1_773_095_400_000_i64, "date_created": 1_773_095_400_000_i64});
    assert_eq!(flatten_field(&item, "size"), "1773095400000");
    assert_ne!(flatten_field(&item, "date_created"), "1773095400000");
    for f in [
        "date_created",
        "dateCreated",
        "due_date",
        "date_updated",
        "start",
        "end",
        "since",
        "created_at",
        "due",
        "timestamp",
        "createdAt",
        "eventTime",
        "startTime",
    ] {
        assert!(is_date_like_field(f), "{f}");
    }
    for f in ["size", "orderindex", "duration", "total", "format", "chat"] {
        assert!(!is_date_like_field(f), "{f}");
    }
    // camelCase audit-log columns are formatted when numeric...
    let item = json!({"createdAt": 1_773_095_400_000_i64, "eventTime": 1_773_095_400_000_i64});
    assert_ne!(flatten_field(&item, "createdAt"), "1773095400000");
    assert_ne!(flatten_field_compact(&item, "eventTime"), "1773095400000");
    // ...but the ID exclusion still wins.
    let item = json!({"startTimeId": 1_773_095_400_000_i64});
    assert!(is_id_field_wins(&item, "startTimeId"));
}

fn is_id_field_wins(item: &serde_json::Value, f: &str) -> bool {
    flatten_field(item, f) == "1773095400000" && flatten_field_compact(item, f) == "1773095400000"
}

#[test]
fn camel_case_date_names_do_not_override_id_exclusion() {
    let item = json!({"userId": 1_773_095_400_000_i64, "eventTimeId": 1_773_095_400_000_i64});
    for f in ["userId", "eventTimeId"] {
        assert!(is_id_field_wins(&item, f), "{f}");
    }
}

#[test]
fn test_flatten_normal_string_not_converted() {
    let val = json!("hello world");
    assert_eq!(flatten_value(Some(&val)), "hello world");
}

#[test]
fn compact_items_includes_optional_field_when_present() {
    let items = vec![json!({"id": "abc123", "name": "demo", "custom_id": "PROJ-42"})];
    let result = compact_items(&items, &["id", "name", "custom_id?"]);
    assert_eq!(result[0]["id"], json!("abc123"));
    assert_eq!(result[0]["custom_id"], json!("PROJ-42"));
    // The marker itself must never leak into the output.
    assert!(result[0].get("custom_id?").is_none());
}

#[test]
fn compact_items_omits_optional_field_when_null() {
    let items = vec![json!({"id": "abc123", "name": "demo", "custom_id": null})];
    let result = compact_items(&items, &["id", "name", "custom_id?"]);
    assert!(result[0].get("custom_id").is_none());
    assert_eq!(result[0]["name"], json!("demo"));
}

#[test]
fn compact_items_omits_optional_field_when_missing() {
    let items = vec![json!({"id": "abc123", "name": "demo"})];
    let result = compact_items(&items, &["id", "name", "custom_id?"]);
    assert!(result[0].get("custom_id").is_none());
}

#[test]
fn compact_items_required_field_still_placeholder_when_missing() {
    let items = vec![json!({"id": "abc123"})];
    let result = compact_items(&items, &["id", "name"]);
    assert_eq!(result[0]["name"], json!("-"));
}

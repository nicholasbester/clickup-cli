use clickup_cli::output::{
    compact_items, flatten_field, flatten_value, format_timestamp_ms, OutputConfig,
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
    // 2026-03-17 00:00:00 UTC as Unix ms = 1773705600000; midnight renders
    // as a bare date.
    let utc = jiff::tz::TimeZone::UTC;
    assert_eq!(
        format_timestamp_ms(1_773_705_600_000, false, &utc).as_deref(),
        Some("2026-03-17")
    );
}

#[test]
fn timestamp_keeps_time_of_day_in_the_given_zone() {
    // 2026-03-09T22:30Z is 04:00 on 2026-03-10 at UTC+5:30 (#170: used to
    // print the UTC date 2026-03-09).
    let ist = jiff::tz::TimeZone::get("Asia/Kolkata").unwrap();
    assert_eq!(
        format_timestamp_ms(1_773_095_400_000, false, &ist).as_deref(),
        Some("2026-03-10 04:00")
    );
    assert_eq!(
        format_timestamp_ms(1_773_095_400_000, true, &ist).as_deref(),
        Some("2026-03-10")
    );
}

#[test]
fn flatten_field_never_formats_ids_and_honours_date_only_flag() {
    // A numeric id in the millisecond range stays a number.
    let item = json!({"id": 1_773_095_400_000_i64, "parent_id": "1773095400000"});
    assert_eq!(flatten_field(&item, "id"), "1773095400000");
    assert_eq!(flatten_field(&item, "parent_id"), "1773095400000");
    // `<field>_time: false` means date only; whatever the local zone, there
    // is no time-of-day part.
    let item = json!({"due_date": "1773095400000", "due_date_time": false});
    let out = flatten_field(&item, "due_date");
    assert_eq!(out.len(), 10, "date only: {out}");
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

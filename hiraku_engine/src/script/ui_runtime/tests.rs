
use super::*;

#[test]
fn expands_read_only_story_values() {
    let context = UiContext::new(BTreeMap::from([(
        "playerName".to_string(),
        StoredValue::String("alice".to_string()),
    )]));

    assert_eq!(
        context.expand_binding("Hello ${playerName}").expect("value exists"),
        "Hello alice"
    );
    assert_eq!(
        context.expand_binding("Hello ${liveSignal}").expect("preserves live signal"),
        "Hello ${liveSignal}"
    );
    for (nanos, expected) in [
        (1, "0.000000001s"),
        (-1, "-0.000000001s"),
        (i64::MIN, "-9223372036.854775808s"),
    ] {
        let context = UiContext::new(BTreeMap::from([(
            "remaining".into(),
            StoredValue::Duration(hiraku_script::ScriptDuration::from_nanos(nanos)),
        )]));
        assert_eq!(context.expand_binding("${remaining}").unwrap(), expected);
    }
    let mut models = crate::ui::UiModels::default();
    models.set(
        "book.state.bookVersions",
        StoredValue::Map(BTreeMap::from([("count".into(), StoredValue::Int(1))])),
    );
    let mut context = UiContext::default();
    context.update_models(&models);
    assert_eq!(
        context.expand_binding("${book.state.bookVersions.count}").unwrap(),
        "1"
    );
    models.set(
        "book.state.bookVersions",
        StoredValue::Map(BTreeMap::from([("count".into(), StoredValue::Int(2))])),
    );
    context.update_models(&models);
    assert_eq!(
        context.story_value("book.state.bookVersions.count"),
        Some(&StoredValue::Int(2))
    );
    assert_eq!(
        models.get("book.state.bookVersions.count"),
        Some(&StoredValue::Int(2))
    );
    assert!(
        models.get("bookVersions").is_none(),
        "no short-name aliases"
    );
}

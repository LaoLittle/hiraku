
use super::*;

#[test]
fn payloads_preserve_tags_and_require_neutral_nominal_owners() {
    let project = hiraku_script::compile_project(
        [
            (
                "shared.hks",
                "global struct Item { label: String }",
            ),
            (
                "shared/state.hks",
                "global struct Item { label: String }\nglobal var count = 0",
            ),
            (
                "main.hks",
                "let .{ Item } = @shared\nlet st = @shared.state\nglobal let item = Item.{ label: \"Alice\" }\nglobal let st_item = st.Item.{ label: \"Bob\" }",
            ),
        ]
        .into_iter()
        .map(|(path, source)| hiraku_script::ScriptSource {
            path: path.into(),
            namespace: None,
            source: source.into(),
        })
        .collect(),
        &hiraku_script::native::NativeRegistry::<()>::new().manifest(),
    )
    .unwrap();
    let symbols = &project.program.modules[project.paths["main.hks"].0 as usize]
        .execution_bytecode()
        .symbols;
    for (name, allowed) in [("shared.Item", true), ("shared.state.Item", false)] {
        let value = Value::Tuple(vec![
            Value::Typed {
                type_id: symbols.find(name).unwrap(),
                value: Box::new(Value::Map(std::collections::BTreeMap::from([(
                    "label".into(),
                    Value::String("Alice".into()),
                )]))),
            },
            Value::Map(std::collections::BTreeMap::from([
                (
                    "numbers".into(),
                    Value::List(vec![
                        Value::UInt(0),
                        Value::UInt(1),
                        Value::UInt(i64::MAX as u64),
                        Value::UInt(i64::MAX as u64 + 1),
                        Value::UInt(u64::MAX),
                        Value::Int(0),
                        Value::Int(1),
                        Value::Int(i64::MIN),
                        Value::Int(i64::MAX),
                        Value::Number(-0.0),
                        Value::Number(1.0),
                        Value::Number(1.5),
                        Value::Duration(hiraku_script::ScriptDuration::from_nanos(i64::MIN)),
                        Value::Duration(hiraku_script::ScriptDuration::from_nanos(i64::MAX)),
                        Value::Duration(hiraku_script::ScriptDuration::from_nanos(1)),
                    ]),
                ),
                (
                    "optional".into(),
                    Value::Optional(Some(Box::new(Value::UInt(1)))),
                ),
            ])),
        ]);
        let value = Value::Map(std::collections::BTreeMap::from([(
            "payload".into(),
            value,
        )]));
        let original = UiPayload::encode(&value, symbols).unwrap();
        let data = crate::state::SaveGameData {
            pending_ui_arguments: vec![original.clone()],
            mounted_ui_overlays: std::collections::BTreeMap::from([(
                "test".into(),
                crate::state::MountedUiOverlay {
                    component: "test".into(),
                    arguments: vec![original.clone()],
                },
            )]),
            ..Default::default()
        };
        use prost::Message;
        let saved = crate::proto::SaveGameData::try_from(&data)
            .unwrap()
            .encode_to_vec();
        let restored: crate::state::SaveGameData =
            crate::proto::SaveGameData::decode(saved.as_slice())
                .unwrap()
                .try_into()
                .unwrap();
        assert_eq!(restored.pending_ui_arguments, data.pending_ui_arguments);
        assert_eq!(restored.mounted_ui_overlays, data.mounted_ui_overlays);
        let payload = &restored.pending_ui_arguments[0];
        let replayed = UiPayload::from_replay(payload.replay_value().unwrap()).unwrap();
        assert_eq!(&replayed, payload);
        assert_eq!(payload, &original);
        if allowed {
            assert_eq!(payload.decode(symbols, &project.program).unwrap(), value);
            assert_eq!(replayed.decode(symbols, &project.program).unwrap(), value);
        } else {
            assert!(payload.decode(symbols, &project.program).is_err());
        }
    }
    for value in [
        Value::Handle { type_id: 1, id: 1 },
        Value::Function {
            module: None,
            symbol: hiraku_script::SymbolId(0),
        },
        Value::Number(f64::NAN),
    ] {
        assert!(UiPayload::plain(&value).is_err());
    }
    let value = Value::Tuple(vec![Value::Unit, Value::Null, Value::Optional(None)]);
    assert_eq!(UiPayload::plain(&value).unwrap().test_value(), value);
    assert_ne!(
        UiPayload::plain(&Value::UInt(1)).unwrap(),
        UiPayload::plain(&Value::Int(1)).unwrap()
    );
    let duration = UiPayload::plain(&Value::Duration(hiraku_script::ScriptDuration::from_nanos(
        1,
    )))
    .unwrap();
    assert_ne!(duration, UiPayload::plain(&Value::Int(1)).unwrap());
    assert_ne!(duration, UiPayload::plain(&Value::Number(1.0)).unwrap());
    assert!(
        UiPayload(Default::default())
            .decode(symbols, &project.program)
            .is_err()
    );
}

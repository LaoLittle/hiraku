use super::*;

fn text(path: &str, start: usize, id: Option<&str>, source: &str, env: &[&str]) -> ScriptText {
    ScriptText { path: path.into(), start, id: id.map(Into::into), source: source.into(), env_paths: env.iter().map(|p| (*p).into()).collect() }
}

#[test]
fn stamping_reclaims_identical_orphans_continues_after_catalog_ids_and_preserves_bytes() {
    let source = "alice: \"一\"\n\"二\"\nema: @id(\"scripts.ch1.a.002\") \"旧\"\n";
    let texts = [
        text("scripts/ch1/a.hks", 5, None, "一", &[]),
        text("scripts/ch1/a.hks", 11, None, "二", &[]),
        text("scripts/ch1/a.hks", 40, Some("scripts.ch1.a.002"), "旧", &[]),
        text("ui/title.ui.hks", 0, None, "Start", &[]),
    ];
    // A regenerated file lost its ids: the unused row with the same text comes
    // back; a deleted line's number is never given to different text.
    let catalog = Catalog::parse("id,original\nscripts.ch1.a.007,deleted line\nscripts.ch1.a.005,二\nui.other.001,Start\n").unwrap();
    let edits = stamp(&texts, Some(&catalog));
    assert_eq!(edits["scripts/ch1/a.hks"], [(5, "@id(\"scripts.ch1.a.008\") ".into()), (11, "@id(\"scripts.ch1.a.005\") ".into())]);
    assert_eq!(edits["ui/title.ui.hks"], [(0, "@id(\"ui.title.001\") ".into())], "orphans are reclaimed only within their file");
    assert_eq!(apply(source, &edits["scripts/ch1/a.hks"]),
        "alice: @id(\"scripts.ch1.a.008\") \"一\"\n@id(\"scripts.ch1.a.005\") \"二\"\nema: @id(\"scripts.ch1.a.002\") \"旧\"\n");
    assert_eq!(id_prefix("脚本/第1章.hks"), "__._1_");
}

#[test]
fn export_adds_rows_and_columns_without_losing_translations_or_deleted_rows() {
    let previous = Catalog::parse("id,original,zh-TW\na.001,旧,舊\ngone.001,删,刪\n").unwrap();
    let texts = [text("a.hks", 0, Some("a.001"), "新", &[]), text("a.hks", 9, Some("a.002"), "二", &[])];
    let catalog = export(Some(previous), &texts, &["zh-TW".into(), "en".into()]).unwrap();
    assert_eq!(catalog.languages, ["zh-TW", "en"]);
    let rows: Vec<_> = catalog.rows.iter().map(|row| (row.id.as_str(), row.original.as_str(), row.translations.clone())).collect();
    assert_eq!(rows, [
        ("a.001", "旧", vec!["舊".to_string(), String::new()]),
        ("gone.001", "删", vec!["刪".into(), String::new()]),
        ("a.002", "二", vec![String::new(), String::new()]),
    ]);
    assert!(export(Some(Catalog::parse("id,original,fr\n").unwrap()), &texts, &["en".into()]).is_err());
}

#[test]
fn check_rejects_new_env_paths_and_reports_stale_until_refreshed() {
    let texts = [
        text("a.hks", 0, Some("a.001"), "你好 #env.player.name", &["player.name"]),
        text("a.hks", 30, Some("a.002"), "现在", &[]),
        text("b.hks", 0, None, "无标记", &[]),
    ];
    let mut catalog = Catalog::parse("id,original,en\na.001,你好 #env.player.name,Hi\na.002,以前,Now #env.secret\n").unwrap();
    let messages = |catalog: &Catalog| check(Some(catalog), &texts, &["en".into()])
        .into_iter().map(|issue| (issue.severity, issue.message)).collect::<Vec<_>>();
    let found = messages(&catalog);
    assert!(found.iter().any(|(s, m)| *s == Severity::Error && m.contains("no @id")));
    assert!(found.iter().any(|(s, m)| *s == Severity::Error && m.contains("#env.secret")));
    assert!(found.iter().any(|(s, m)| *s == Severity::Warning && m.contains("`a.002` changed")));
    assert!(!found.iter().any(|(_, m)| m.contains("a.001") && m.contains("player")), "omitting an env path is allowed");
    assert_eq!(refresh(&mut catalog, &texts, Some(&HashSet::from(["a.002".to_string()]))), 1);
    assert!(!messages(&catalog).iter().any(|(_, m)| m.contains("changed")));
}

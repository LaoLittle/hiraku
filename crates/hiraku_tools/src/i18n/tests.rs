use super::*;

fn text(path: &str, start: usize, id: Option<&str>, source: &str, env: &[&str]) -> ScriptText {
    ScriptText { path: path.into(), start, id: id.map(Into::into), source: source.into(), env_paths: env.iter().map(|p| (*p).into()).collect() }
}

struct TempProject(std::path::PathBuf);

impl TempProject {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hiraku-cli-i18n-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("settings.hson"),
            r#".{localization: .{original: "zh-CN", languages: [
                .{id: "zh-CN", name: "简体中文"},
                .{id: "zh-TW", name: "繁體中文"},
                .{id: "en", name: "English"},
            ]}}"#,
        )
        .unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    fn extract(&self) -> Result<(Vec<ScriptText>, Vec<String>), String> {
        let loc = hiraku_engine::project_localization(&self.0, "settings.hson", "startup.hks")?;
        let texts = loc
            .texts
            .into_iter()
            .map(|t| ScriptText {
                path: t.path,
                start: t.start,
                id: t.id,
                source: t.source,
                env_paths: t.env_paths,
            })
            .collect();
        Ok((texts, loc.translations))
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn export_syncs_base_updates_matched_originals_keeps_translations_and_preserves_unmatched_rows() {
    let previous = Catalog::parse("id,original,zh-TW\na.001,旧,舊\ngone.001,删,刪\n").unwrap();
    let texts = [
        text("a.hks", 0, Some("a.001"), "新", &[]),
        text("a.hks", 9, Some("a.002"), "二", &[]),
        // Duplicate of a.002 in another file should deduplicate to a single CSV row.
        text("b.hks", 0, Some("a.002"), "二", &[]),
    ];
    let catalog = export(Some(previous), &texts, &["zh-TW".into(), "en".into()]).unwrap();
    assert_eq!(catalog.languages, ["zh-TW", "en"]);
    let rows: Vec<_> = catalog
        .rows
        .iter()
        .map(|row| (row.id.as_str(), row.original.as_str(), row.translations.clone()))
        .collect();
    assert_eq!(
        rows,
        [
            ("a.001", "新", vec!["舊".to_string(), String::new()]),
            ("gone.001", "删", vec!["刪".into(), String::new()]),
            ("a.002", "二", vec![String::new(), String::new()]),
        ]
    );
    assert!(export(Some(Catalog::parse("id,original,fr\n").unwrap()), &texts, &["en".into()]).is_err());
}

#[test]
fn export_rejects_conflicting_sources_for_same_id() {
    let texts = [
        text("a.hks", 0, Some("dup"), "原文A", &[]),
        text("b.hks", 0, Some("dup"), "原文B", &[]),
    ];
    let err = export(None, &texts, &["en".into()]).expect_err("conflicting id must fail");
    assert!(err.contains("dup"));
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
    assert!(found.iter().any(|(s, m)| *s == Severity::Error && m.contains("no text id")));
    assert!(found.iter().any(|(s, m)| *s == Severity::Error && m.contains("#env.secret")));
    assert!(found.iter().any(|(s, m)| *s == Severity::Warning && m.contains("`a.002` changed")));
    assert!(!found.iter().any(|(_, m)| m.contains("a.001") && m.contains("player")), "omitting an env path is allowed");
    assert_eq!(refresh(&mut catalog, &texts, Some(&HashSet::from(["a.002".to_string()]))), 1);
    assert!(!messages(&catalog).iter().any(|(_, m)| m.contains("changed")));
}

#[test]
fn end_to_end_base_csv_sync_workflow_with_dedup_pinned_edit_unpinned_edit_and_delete() {
    let project = TempProject::new("workflow");
    project.write(
        "startup.hks",
        r##"
            say("爱丽丝", "你好")
            say("爱丽丝", "#id[hero.intro]初次见面")
            say("爱丽丝", "会被修改的未固定句子")
            say("爱丽丝", "会被删除的句子")
            story.goto(@ch2)
        "##,
    );
    project.write(
        "ch2.hks",
        r##"
            say("爱丽丝", "你好")
            narrate("继续前行")
        "##,
    );
    project.write(
        "ui/hud.hks",
        r##"
            global fn main(modal: Modal<Unit, Unit>) -> UiNode {
                box {
                    column {
                        text("你好")
                        button { text("#id[ui.ok]确定") }.onClick { modal.close(()) }
                    }
                }.fill()
            }
        "##,
    );

    // 1. Initial export without an existing base CSV.
    let (texts_v1, langs) = project.extract().expect("extract v1");
    let catalog_v1 = export(None, &texts_v1, &langs).expect("export v1");

    // Identical text across files & Story/UI ("爱丽丝", "你好") occupies 1 CSV row each.
    let alice_id = hiraku_script::hir::auto_text_id("爱丽丝");
    let hello_id = hiraku_script::hir::auto_text_id("你好");
    let unpinned_old_id = hiraku_script::hir::auto_text_id("会被修改的未固定句子");
    let deleted_id = hiraku_script::hir::auto_text_id("会被删除的句子");
    let ch2_id = hiraku_script::hir::auto_text_id("继续前行");

    assert_eq!(catalog_v1.rows.len(), 7);
    for row in &catalog_v1.rows {
        assert!(!row.original.contains("#id["), "original must strip #id[...]: {:?}", row);
    }

    // 2. Simulate translators filling in zh-TW and en translations into the CSV.
    let mut translated = Catalog::parse(&catalog_v1.to_csv()).unwrap();
    for row in &mut translated.rows {
        match row.id.as_str() {
            id if id == alice_id => row.translations = vec!["愛麗絲".into(), "Alice".into()],
            id if id == hello_id => row.translations = vec!["妳好".into(), "Hello".into()],
            "hero.intro" => row.translations = vec!["初次見面".into(), "Nice to meet you".into()],
            id if id == unpinned_old_id => row.translations = vec!["舊未固定".into(), "Old unpinned".into()],
            id if id == deleted_id => row.translations = vec!["舊刪除".into(), "Old deleted".into()],
            id if id == ch2_id => row.translations = vec!["繼續前行".into(), "Keep going".into()],
            "ui.ok" => row.translations = vec!["確定".into(), "OK".into()],
            other => panic!("unexpected row {other}"),
        }
    }
    assert!(
        check(Some(&translated), &texts_v1, &langs).is_empty(),
        "fully translated v1 should have zero errors or warnings"
    );

    // 3. Edit scripts:
    //    - Modify pinned `#id[hero.intro]` wording -> keeps translations, updates `original`
    //    - Modify unpinned line -> old row preserved verbatim, new row appended
    //    - Delete a line -> old row preserved verbatim
    //    - Keep `"你好"` and `"爱丽丝"` across files -> translations preserved
    project.write(
        "startup.hks",
        r##"
            say("爱丽丝", "你好")
            say("爱丽丝", "#id[hero.intro]初次见面，请多关照")
            say("爱丽丝", "修改后的未固定句子")
            story.goto(@ch2)
        "##,
    );

    let (texts_v2, langs) = project.extract().expect("extract v2");
    let synced_v2 = export(Some(translated), &texts_v2, &langs).expect("export v2");
    let reparsed_v2 = Catalog::parse(&synced_v2.to_csv()).expect("round-trip CSV");

    let unpinned_new_id = hiraku_script::hir::auto_text_id("修改后的未固定句子");
    let find_row = |id: &str| {
        reparsed_v2
            .rows
            .iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("missing row {id}"))
    };

    // Pinned `#id[hero.intro]`: `original` updated to clean new source, translations kept!
    let intro = find_row("hero.intro");
    assert_eq!(intro.original, "初次见面，请多关照");
    assert_eq!(intro.translations, ["初次見面", "Nice to meet you"]);

    // Deleted row: preserved verbatim with translations!
    let deleted = find_row(&deleted_id);
    assert_eq!(deleted.original, "会被删除的句子");
    assert_eq!(deleted.translations, ["舊刪除", "Old deleted"]);

    // Modified unpinned row: old row preserved verbatim, new row added with empty translations!
    let unpinned_old = find_row(&unpinned_old_id);
    assert_eq!(unpinned_old.original, "会被修改的未固定句子");
    assert_eq!(unpinned_old.translations, ["舊未固定", "Old unpinned"]);
    let unpinned_new = find_row(&unpinned_new_id);
    assert_eq!(unpinned_new.original, "修改后的未固定句子");
    assert_eq!(unpinned_new.translations, ["", ""]);

    // Unchanged shared texts & UI texts: preserved with translations!
    assert_eq!(find_row(&hello_id).translations, ["妳好", "Hello"]);
    assert_eq!(find_row("ui.ok").translations, ["確定", "OK"]);

    // `hiraku-cli i18n check` after sync must produce zero Errors (only Warnings for unused preserved rows & untranslated new row).
    let issues = check(Some(&reparsed_v2), &texts_v2, &langs);
    let errors: Vec<_> = issues.iter().filter(|i| i.severity == Severity::Error).collect();
    assert!(errors.is_empty(), "expected no errors after sync, got: {errors:?}");
    assert!(
        issues.iter().any(|i| i.severity == Severity::Warning && i.message.contains(&deleted_id) && i.message.contains("no longer used")),
        "deleted preserved row should only be a warning: {issues:?}"
    );
    assert!(
        issues.iter().any(|i| i.severity == Severity::Warning && i.message.contains(&unpinned_old_id) && i.message.contains("no longer used")),
        "old unpinned preserved row should only be a warning: {issues:?}"
    );
    assert!(
        issues.iter().any(|i| i.severity == Severity::Warning && i.message.contains("1 untranslated")),
        "new unpinned row should be counted as untranslated: {issues:?}"
    );
}

#[test]
fn end_to_end_story_and_ui_cross_boundary_conflict_fails_extraction() {
    let project = TempProject::new("conflict");
    project.write("startup.hks", "narrate(\"#id[cross.id]剧情文本\")\n");
    project.write(
        "ui/panel.hks",
        r##"
            global fn main(modal: Modal<Unit, Unit>) -> UiNode {
                box { button { text("#id[cross.id]界面文本") }.onClick { modal.close(()) } }.fill()
            }
        "##,
    );

    let err = project
        .extract()
        .expect_err("Story + UI cross-boundary #id conflict must fail");
    assert!(err.contains("cross.id"), "error should mention conflicting id: {err}");
}

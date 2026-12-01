use super::*;

fn row(id: &str, original: &str, translations: &[&str]) -> CatalogRow {
    CatalogRow { id: id.into(), original: original.into(), translations: translations.iter().map(|t| (*t).into()).collect(), line: 0 }
}

#[test]
fn excel_round_trip_preserves_quotes_separators_newlines_and_leading_zeroes() {
    let catalog = Catalog {
        languages: vec!["zh-TW".into(), "en-US".into()],
        rows: vec![
            row("001", "他说：\"走吧\"，然后——", &["他說：\"走吧\"，然後——", "He said, \"let's go\"\nand then"]),
            row("a.b-2", " 空格 ", &["", ""]),
        ],
    };
    let csv = catalog.to_csv();
    assert!(csv.starts_with('\u{feff}') && csv.contains("\r\n"));
    let mut parsed = Catalog::parse(&csv).unwrap();
    for row in &mut parsed.rows {
        row.line = 0;
    }
    assert_eq!(parsed, catalog);
    assert_eq!(Catalog::parse(&csv).unwrap().rows[1].line, 4, "embedded newlines advance diagnostics");
}

#[test]
fn spreadsheet_exports_may_drop_trailing_cells_and_quotes() {
    let parsed = Catalog::parse("id,original,zh-TW,en-US\nx,原文\n\n,,,\ny,一,壹\r\n").unwrap();
    assert_eq!(parsed.rows, vec![
        CatalogRow { line: 2, ..row("x", "原文", &["", ""]) },
        CatalogRow { line: 5, ..row("y", "一", &["壹", ""]) },
    ]);
}

#[test]
fn malformed_tables_report_their_line() {
    for (text, line) in [
        ("id,text\n", 1),
        ("id,original,zh-TW,zh-TW\n", 1),
        ("id,original,en\nx,a,b\nx,c,d\n", 3),
        ("id,original,en\nx,a,b,c\n", 2),
        ("id,original,en\n,a,b\n", 2),
        ("id,original,en\nx,\"a\nb,c\n", 2),
        ("id,original,en\nx,a\"b,c\n", 2),
    ] {
        assert_eq!(Catalog::parse(text).unwrap_err().line, line, "{text:?}");
    }
}

#[test]
fn translations_follow_the_fallback_chain_and_omit_untranslated_ids() {
    let catalog = Catalog::parse("id,original,zh-TW,zh-HK\nboth,原,繁,港\nshared,原,繁,\nnone,原,,\n").unwrap();
    let hk = catalog.translations(&["zh-HK", "zh-TW"]);
    assert_eq!(hk.get("both").map(AsRef::as_ref), Some("港"));
    assert_eq!(hk.get("shared").map(AsRef::as_ref), Some("繁"));
    assert!(!hk.contains_key("none"));
    assert!(catalog.translations(&["fr"]).is_empty());
}

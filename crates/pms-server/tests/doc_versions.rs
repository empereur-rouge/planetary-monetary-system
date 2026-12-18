//! Le tableau « Versions » de `documentation/MOC.md` doit égaler les vraies
//! constantes (0.35.0 A7).
//!
//! Il avait dérivé deux fois (`0.8.0` / `10` / `2.0.0` / `12`, puis `0.33.0` /
//! `16` / `3.21.0` / `52`) parce que rien ne le vérifiait. Ce test lit le MOC et
//! compare chaque ligne à sa source : `Cargo.toml` du workspace, `CURRENT_VER`,
//! `DAG_VERSION`, `API_VERSION`. Le `protocol_version` P2P vient des TOML et
//! n'est pas couvert ici.

use std::path::PathBuf;

fn moc() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../documentation/MOC.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// La première valeur entre backquotes de la dernière cellule de la ligne du
/// tableau qui contient `marker`.
fn documented(moc: &str, marker: &str) -> String {
    let row = moc
        .lines()
        .find(|l| l.starts_with('|') && l.contains(marker))
        .unwrap_or_else(|| panic!("MOC versions table has no row containing {marker:?}"));
    let last_cell = row.trim().trim_end_matches('|').rsplit('|').next().unwrap_or_default();
    last_cell
        .split('`')
        .nth(1)
        .unwrap_or_else(|| panic!("no `value` in the last cell of {row:?}"))
        .to_string()
}

#[test]
fn moc_versions_table_matches_the_constants() {
    let moc = moc();
    let expected = [
        ("| Software |", env!("CARGO_PKG_VERSION").to_string()),
        ("`CURRENT_VER`", pms_storage::CURRENT_VER.to_string()),
        ("`DAG_VERSION`", pms_storage::DAG_VERSION.to_string()),
        ("`API_VERSION`", pms_server::api_fn::version::API_VERSION.to_string()),
    ];
    for (marker, code) in expected {
        let doc = documented(&moc, marker);
        println!("[doc_versions] {marker:<16} MOC={doc:<8} code={code}");
        assert_eq!(doc, code, "documentation/MOC.md row {marker} is stale");
    }
}

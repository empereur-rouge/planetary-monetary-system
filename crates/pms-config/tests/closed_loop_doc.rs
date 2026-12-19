//! Garde de `docs/CLOSED_LOOP.md` (0.35.0 A7).
//!
//! La page publique qui décrit le profil `closed_loop` doit rester **vraie** et
//! **sobre** :
//!
//! 1. aucun mot qui présenterait PMS comme un placement ou une vente de jetons,
//!    ni comme une affirmation juridique (listes : [`BANNED_WORD_STARTS`],
//!    [`BANNED_PHRASES`]) ;
//! 2. chaque interrupteur de [`Feature::ALL`] figure dans le tableau
//!    « The switches », avec le statut que le CODE lui donne
//!    ([`Feature::forbidden_by_closed_loop`]) — ajouter un interrupteur sans
//!    mettre la page à jour fait échouer ce test ;
//! 3. les deux profils sont nommés, et chaque fichier cité dans « Where it
//!    lives in the code » existe.

use std::path::PathBuf;

use pms_config::{Feature, LaunchProfile};

/// Racine du repo (`crates/pms-config/../..`), canonique : le chemin contient
/// des espaces sur le disque externe.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn read_doc() -> String {
    let path = repo_root().join("docs/CLOSED_LOOP.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// Le corps de la section `## {heading}`, jusqu'à la section suivante.
fn section<'a>(doc: &'a str, heading: &str) -> &'a str {
    let rest = doc
        .split(&format!("## {heading}\n"))
        .nth(1)
        .unwrap_or_else(|| panic!("docs/CLOSED_LOOP.md must have a `## {heading}` section"));
    rest.split("\n## ").next().unwrap_or(rest)
}

/// Les cellules d'une ligne de tableau Markdown (`| a | b |` → `["a", "b"]`).
fn cells(line: &str) -> Vec<&str> {
    line.trim().trim_matches('|').split('|').map(str::trim).collect()
}

/// Les lignes de données d'un tableau (en-tête et séparateur exclus).
fn table_rows(section: &str) -> Vec<Vec<&str>> {
    section
        .lines()
        .filter(|l| l.starts_with('|'))
        .skip(2)
        .map(cells)
        .collect()
}

/// Débuts de mots interdits (insensible à la casse, début de mot uniquement :
/// `return` attrape `returns`, pas `nonreturnable`).
const BANNED_WORD_STARTS: &[&str] = &[
    "invest", "yield", "return", "profit", "dividend", "apprecia", "legal", "regulat",
];

/// Expressions interdites, cherchées sur la suite des mots du texte entier
/// (une expression coupée par un retour à la ligne est trouvée aussi).
const BANNED_PHRASES: &[&str] = &["mainnet launch", "token sale"];

/// Les termes interdits trouvés dans `text`, chacun avec son mot.
fn banned_hits(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut hits: Vec<String> = words
        .iter()
        .filter_map(|w| BANNED_WORD_STARTS.iter().find(|s| w.starts_with(**s)).map(|s| format!("`{s}…`: {w}")))
        .collect();
    let joined = words.join(" ");
    hits.extend(BANNED_PHRASES.iter().filter(|p| joined.contains(**p)).map(|p| format!("`{p}`")));
    hits
}

#[test]
fn closed_loop_doc_has_no_gain_or_legal_wording() {
    let doc = read_doc();
    let hits = banned_hits(&doc);
    println!("[closed_loop_doc] {} lines scanned, banned hits: {hits:?}", doc.lines().count());
    assert!(hits.is_empty(), "docs/CLOSED_LOOP.md uses banned wording: {hits:?}");

    // Le détecteur lui-même : chaque forme doit être attrapée (majuscules,
    // pluriel, expression coupée par un retour à la ligne) — sinon la
    // vérification ci-dessus serait vide.
    for probe in [
        "Investors", "high YIELD", "it returns", "TOKEN\n  SALE", "mainnet launch",
        "legally", "regulated", "profits", "dividends", "appreciation",
    ] {
        let found = banned_hits(probe);
        println!("[closed_loop_doc] probe {probe:?} -> {found:?}");
        assert!(!found.is_empty(), "the detector missed {probe:?}");
    }
    assert!(banned_hits("nonreturnable unprofitable").is_empty(), "word start only");
}

#[test]
fn closed_loop_doc_lists_every_switch_with_its_code_status() {
    let doc = read_doc();
    // (nom sans backquotes, statut de la dernière colonne en minuscules)
    let rows: Vec<(String, String)> = table_rows(section(&doc, "The switches"))
        .into_iter()
        .map(|c| (c[0].trim_matches('`').to_string(), c[c.len() - 1].to_lowercase()))
        .collect();

    let mut doc_names: Vec<&str> = rows.iter().map(|(n, _)| n.as_str()).collect();
    let mut code_names: Vec<&str> = Feature::ALL.iter().map(|f| f.as_str()).collect();
    doc_names.sort_unstable();
    code_names.sort_unstable();
    println!("[closed_loop_doc] switches in doc={doc_names:?}");
    assert_eq!(doc_names, code_names, "the switches table must list exactly Feature::ALL");

    for feature in Feature::ALL {
        let name = feature.as_str();
        let status = &rows.iter().find(|(n, _)| n == name).expect("checked above").1;
        let forbidden = feature.forbidden_by_closed_loop();
        println!("[closed_loop_doc] {name:<16} code forbidden={forbidden:<5} doc status={status:?}");
        if forbidden {
            assert_eq!(status, "forbidden", "`{name}` is forbidden by the code, the page says {status:?}");
        } else {
            assert!(status.starts_with("allowed"), "`{name}` is allowed by the code, the page says {status:?}");
        }
    }
}

#[test]
fn closed_loop_doc_names_both_profiles_and_existing_files() {
    let doc = read_doc();
    for profile in [LaunchProfile::Open, LaunchProfile::ClosedLoop] {
        let quoted = format!("`{}`", profile.as_str());
        println!("[closed_loop_doc] profile {quoted} named: {}", doc.contains(&quoted));
        assert!(doc.contains(&quoted), "profile {quoted} not named");
    }

    let root = repo_root();
    let mut checked = 0;
    for row in table_rows(section(&doc, "Where it lives in the code")) {
        // Chaque `chemin` entre backquotes de la colonne « File » (les noms de
        // fonctions, sans `/`, sont ignorés).
        for path in row[1].split('`').skip(1).step_by(2).filter(|p| p.contains('/')) {
            let exists = root.join(path).is_file();
            println!("[closed_loop_doc] {path} exists={exists}");
            assert!(exists, "docs/CLOSED_LOOP.md cites a missing file: {path}");
            checked += 1;
        }
    }
    assert!(checked >= 7, "expected the code table to cite at least 7 files, found {checked}");
}

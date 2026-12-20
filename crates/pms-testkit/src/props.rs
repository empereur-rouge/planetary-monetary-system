//! Configuration partagée des tests de propriétés `proptest` (0.38.0 B7f).

use proptest::strategy::Strategy;
use proptest::test_runner::{Config, RngSeed, TestCaseError, TestRunner};

/// Config des propriétés du système. `PROPTEST_CASES` (défaut 256) et
/// `PROPTEST_RNG_SEED` sont lus par `Config::default()`. Sans graine imposée,
/// une graine est tirée puis AFFICHÉE : un échec se rejoue à l'identique avec
/// `PROPTEST_RNG_SEED=<graine>`. Pas de fichier de régressions
/// (`failure_persistence: None`) : la graine affichée en tient lieu.
///
/// # Examples
///
/// ```
/// let c = pms_testkit::props_config();
/// assert!(matches!(c.rng_seed, proptest::test_runner::RngSeed::Fixed(_)));
/// ```
pub fn props_config() -> Config {
    props_config_with(256)
}

/// Comme [`props_config`], avec `default_cases` cas quand `PROPTEST_CASES`
/// n'est pas posé (propriétés coûteuses : un cas = plusieurs appels HTTP).
pub fn props_config_with(default_cases: u32) -> Config {
    let mut config = Config {
        failure_persistence: None,
        ..Config::default()
    };
    if std::env::var("PROPTEST_CASES").is_err() {
        config.cases = default_cases;
    }
    // Chaque pas de réduction rejoue un cas complet (blocs, parfois HTTP) :
    // borné, sauf `PROPTEST_MAX_SHRINK_ITERS` explicite. La graine affichée
    // rejoue de toute façon le cas d'origine.
    if std::env::var("PROPTEST_MAX_SHRINK_ITERS").is_err() {
        config.max_shrink_iters = 64;
    }
    if matches!(config.rng_seed, RngSeed::Random) {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        config.rng_seed = RngSeed::Fixed(seed);
    }
    println!("proptest: {} cases, PROPTEST_RNG_SEED={}", config.cases, config.rng_seed);
    config
}

/// Lance la propriété `check` sur `config.cases` valeurs de `strategy`, chacune
/// avec son numéro (1, 2, …) ; panique avec `label` et la valeur réduite au
/// premier échec. Rend le nombre de cas.
pub fn run_props<S: Strategy>(
    label: &str,
    config: Config,
    strategy: &S,
    check: impl Fn(S::Value, u64) -> Result<(), String>,
) -> u32 {
    let cases = config.cases;
    let mut runner = TestRunner::new(config);
    let n = std::cell::Cell::new(0u64);
    let result = runner.run(strategy, |v| {
        n.set(n.get() + 1);
        check(v, n.get()).map_err(TestCaseError::fail)
    });
    if let Err(e) = result {
        panic!("{label} failed: {e}");
    }
    cases
}

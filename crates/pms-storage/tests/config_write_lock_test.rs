//! `apply_config_update_checked` — la vérification et l'écriture sont atomiques
//! (0.35.0 phase A1, constat de revue).
//!
//! Avant le verrou d'écriture de config, deux mises à jour concurrentes lisaient
//! la même config de départ : un contrôle « ce changement resserre-t-il ? »
//! pouvait être validé contre une valeur déjà périmée, puis l'écriture la plus
//! lente écrasait la plus récente (plafond 1000, A = 900 et B = 100 passent tous
//! deux contre 1000 ; B s'écrit, puis A → le plafond REMONTE à 900).
//!
//! Scénario de contention : 8 threads, libérés ensemble par une barrière, lisent
//! le plafond courant puis proposent « plafond − 1 » en boucle, avec un contrôle
//! « resserrage seul ». Deux threads qui lisent la même valeur proposent la même
//! cible : avec un contrôle atomique, le second voit la valeur déjà baissée et
//! est refusé (égalité ≠ resserrage). Sans atomicité, les deux passent contre la
//! même valeur de départ.
//!
//! Run : `cargo test -p pms-storage --test config_write_lock_test -- --nocapture`

use std::sync::{Arc, Barrier, Mutex};

use pms_config::{ConfigUpdate, Direction, RuntimeConfig, direction};
use pms_storage::ConfigStorage;

const THREADS: usize = 8;
const ROUNDS: usize = 40;

#[tokio::test]
async fn concurrent_tighten_only_updates_are_serialized() -> anyhow::Result<()> {
    let ts = pms_testkit::test_rocks_store("config-lock").await?;
    let store = ts.store.clone();
    let start = store.get_runtime_config()?.max_mint_per_block;
    assert_eq!(start, 1_000_000, "baseline cap (default)");

    // Valeur de départ vue par chaque mise à jour ACCEPTÉE.
    let accepted_starts = Arc::new(Mutex::new(Vec::<u64>::new()));
    let barrier = Arc::new(Barrier::new(THREADS));

    let mut handles = Vec::new();
    for t in 0..THREADS {
        let store = store.clone();
        let accepted_starts = accepted_starts.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || -> anyhow::Result<usize> {
            barrier.wait();
            let mut applied = 0;
            for r in 0..ROUNDS {
                // Lecture HORS verrou : c'est elle qui peut être périmée.
                let seen = store.get_runtime_config()?.max_mint_per_block;
                let update = ConfigUpdate::SetMaxMint { amount: seen - 1 };
                let check = |current: &RuntimeConfig| {
                    if direction(&update, current) == Direction::Tighten {
                        accepted_starts
                            .lock()
                            .unwrap()
                            .push(current.max_mint_per_block);
                        Ok(())
                    } else {
                        Err("not a tighten of the current cap".to_string())
                    }
                };
                let block_id = format!("t{t}-r{r}");
                match store.apply_config_update_checked(
                    &update,
                    &block_id,
                    (t * ROUNDS + r) as i64,
                    &check,
                ) {
                    Ok(_) => applied += 1,
                    Err(pms_storage::ConfigApplyError::Refused(_)) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(applied)
        }));
    }
    let mut applied = 0usize;
    for h in handles {
        applied += h.join().expect("thread")?;
    }

    let starts = accepted_starts.lock().unwrap().clone();
    let mut distinct = starts.clone();
    distinct.sort_unstable();
    distinct.dedup();
    let history = store.get_config_history()?;
    let final_cap = store.get_runtime_config()?.max_mint_per_block;

    println!(
        "   attempts={} applied={applied} history_entries={} accepted_starts={} distinct={}",
        THREADS * ROUNDS,
        history.len(),
        starts.len(),
        distinct.len()
    );
    println!("   start_cap={start} final_cap={final_cap} (expected start - applied = {})", start - applied as u64);

    assert!(applied > ROUNDS, "the scenario must produce real contention, applied={applied}");
    assert_eq!(
        distinct.len(),
        starts.len(),
        "two accepted updates validated against the same starting cap (check and write not atomic)"
    );
    assert_eq!(applied, history.len(), "every applied update is in the history");
    assert_eq!(
        final_cap,
        start - applied as u64,
        "each accepted update lowers the cap by exactly 1 from the previous one"
    );
    Ok(())
}

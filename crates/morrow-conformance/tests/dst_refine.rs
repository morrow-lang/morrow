//! Workload 5: refinement and contract soundness (see `morrow_conformance::refine`).

use morrow_conformance::dst::DstConfig;
use morrow_conformance::refine::run_workload5;

#[test]
fn workload5_refinements_are_sound() {
    let config = DstConfig::from_env();
    let stats = run_workload5(config);
    eprintln!("{stats}");
    for failure in stats.failures.iter().take(5) {
        eprintln!("{failure}\n");
    }
    assert!(
        stats.failures.is_empty(),
        "{} workload5 failure(s); first: {}",
        stats.failures.len(),
        stats.failures[0]
    );
    assert_eq!(stats.seeds, config.seeds);
    if config.seeds >= 20 {
        stats.check_coverage().unwrap();
    }
}

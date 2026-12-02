use super::*;
use proptest::prelude::*;

fn usage(prompt: u32, completion: u32, cached: u32, written: u32) -> Usage {
    Usage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        cached_tokens: cached,
        cache_write_tokens: written,
        cost_usd: None,
        local: false,
    }
}

#[test]
fn base_and_ultra_budgets() {
    assert_eq!(budget(false, Some(1_000_000)), 8_000);
    assert_eq!(budget(true, None), 32_000);
    assert_eq!(budget(true, Some(128_000)), 64_000);
    assert_eq!(budget(true, Some(1_000_000)), 100_000);
}

#[test]
fn an_8k_ollama_window_gets_a_4k_ultra_budget() {
    let file = "version = 1\n[[provider]]\nid = \"ollama\"\ncontext_window = 8192\n";
    let ollama = crate::ai::registry::parse(std::path::Path::new("providers.toml"), file)
        .unwrap()
        .into_iter()
        .find(|p| p.id == "ollama")
        .unwrap();
    assert!(ollama.is_local());
    assert_eq!(budget(true, ollama.context_window), 4_096);
}

#[test]
fn estimates_round_up_and_follow_the_factor() {
    assert_eq!(estimate(0, 4.0), 0);
    assert_eq!(estimate(9, 4.0), 3);
    assert_eq!(estimate(10, 2.0), 5);
}

#[test]
fn money_needs_both_prices_and_cache_is_not_charged_twice() {
    assert!(Prices::new(Some(3.0), None, None).is_none());
    let p = Prices::new(Some(3.0), Some(15.0), Some(0.3)).unwrap();
    // 600k fresh and written at 3, 400k read at 0.3, 100k out at 15.
    let c = cost(&usage(1_000_000, 100_000, 400_000, 100_000), &p);
    assert!((c - (1.8 + 0.12 + 1.5)).abs() < 1e-9);
}

#[test]
fn the_ratio_is_learned_per_model_and_stays_clamped() {
    let d = tempfile::tempdir().unwrap();
    let data = d.path().join("data");
    std::fs::create_dir_all(cartograph_core::paths::workspace_dir(&data, "w")).unwrap();
    assert_eq!(factor(&data, "w", "m"), 4.0);
    let u = usage(200, 5, 0, 0);
    // The model reported twice what was estimated: its tokens are shorter, so the factor halves.
    record(&data, "w", "t1", "m", &u, 100, 8_000, Some(200), 4.0).unwrap();
    assert!((factor(&data, "w", "m") - 2.0).abs() < 1e-9);
    assert_eq!(factor(&data, "w", "other"), 4.0);
    // A far-off report is clamped.
    record(&data, "w", "t2", "x", &u, 1, 8_000, Some(100_000), 4.0).unwrap();
    assert!((factor(&data, "w", "x") - 1.0).abs() < 1e-9);
}

proptest! {
    #[test]
    fn the_estimate_of_what_fits_never_exceeds_the_budget(
        costs in prop::collection::vec(0u32..20_000, 0..60),
        ultra in any::<bool>(),
        window in prop::option::of(1_000u32..2_000_000),
        fixed in 0u32..10_000,
    ) {
        let room = budget(ultra, window).saturating_sub(fixed);
        let n = fit(&costs, room);
        let used: u64 = costs[..n].iter().map(|&c| u64::from(c)).sum();
        prop_assert!(used <= u64::from(room));
        // Greedy: the next block, when there is one, is the one that didn't fit.
        if let Some(&next) = costs.get(n) {
            prop_assert!(used + u64::from(next) > u64::from(room));
        }
    }
}

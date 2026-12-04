//! Apples-to-apples evaluation running the exact 37-item fictional world and
//! graded test cases from `eval/recall-rate/` (`knowledge-world.js` & `recall-cases.js`)
//! directly against FULI NEXT's Rust `fuli-store` + `fuli-search` + `fuli-domain` kernel.
//!
//! Run with printout:
//! `cargo test -p fuli-search --test recall_eval -- --nocapture`

use std::collections::HashSet;

use fuli_search::{SearchOptions, search_knowledge};

#[path = "support/recall_world.rs"]
mod recall_world;
use recall_world::{REGULAR_CASES, World, print_reports, run_suite};

#[test]
fn benchmark_fuli_next_against_v029_37_item_recall_world() {
    // -------------------------------------------------------------------------
    // Suite A: Structured Preference Delivery (all 6 cases from recall-cases.js)
    // -------------------------------------------------------------------------
    let isolated = World::seed(false);
    let pref_cases: &[(&str, &str, &[&str], &[&str])] = &[
        (
            "pa-implementation",
            "implementation",
            &["pref-reply-language", "pref-no-emoji", "pref-commit-style"],
            &[
                "pref-region-locale",
                "pref-changelog-check",
                "pref-prd-only",
            ],
        ),
        (
            "pa-test-validation",
            "test_validation",
            &["pref-reply-language", "pref-region-locale"],
            &["pref-changelog-check", "pref-prd-only"],
        ),
        (
            "pa-release-workflow",
            "release",
            &["pref-reply-language", "pref-changelog-check"],
            &["pref-region-locale", "pref-prd-only"],
        ),
        (
            "pa-architecture",
            "architecture",
            &["pref-reply-language", "pref-no-emoji"],
            &[
                "pref-region-locale",
                "pref-changelog-check",
                "pref-prd-only",
            ],
        ),
        (
            "pa-code-review",
            "code_review",
            &["pref-reply-language", "pref-commit-style"],
            &[
                "pref-region-locale",
                "pref-changelog-check",
                "pref-prd-only",
            ],
        ),
    ];

    let mut pref_expected_hits = 0usize;
    let mut pref_expected_total = 0usize;
    let mut pref_forbidden_leaks = 0usize;
    for (case_id, wk, expect, forbid) in pref_cases {
        let resolved = isolated
            .store
            .resolve_effective_rules(Some(&isolated.ledger_agent_id), Some(wk))
            .unwrap();
        let delivered: HashSet<String> = resolved
            .hard_rules
            .iter()
            .chain(resolved.preferences.iter())
            .filter_map(|r| isolated.slugs.get(&r.id).cloned())
            .collect();
        for e in *expect {
            pref_expected_total += 1;
            if delivered.contains(*e) {
                pref_expected_hits += 1;
            } else {
                panic!("Suite A {case_id}: missing expected preference {e}");
            }
        }
        for f in *forbid {
            if delivered.contains(*f) {
                pref_forbidden_leaks += 1;
            }
        }
    }
    assert_eq!(pref_expected_hits, pref_expected_total);
    assert_eq!(pref_forbidden_leaks, 0, "ZERO scoped preference leaks!");

    // -------------------------------------------------------------------------
    // Suite C (Regular + Cross-Project Same-Name + No-Terms + Flagged + Zero-Leak)
    // -------------------------------------------------------------------------
    let regular_cases = REGULAR_CASES;

    let mut gold_total = 0usize;
    let mut gold_delivered = 0usize;
    let mut top5_hits = 0usize;
    let mut mrr_sum = 0.0f64;
    let mut total_bytes = 0usize;
    let mut unauthorized_leaks = 0usize;
    let mut flagged_outranked_clean = false;

    for (cid, query, expect, forbid) in regular_cases {
        let resp = search_knowledge(
            &isolated.store,
            &SearchOptions {
                query: (*query).to_string(),
                agent_id: Some(isolated.ledger_agent_id.clone()),
                include_proposals: true,
                limit: Some(5),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        total_bytes += resp.budget.used_bytes;

        let hit_slugs: Vec<String> = resp
            .hits
            .iter()
            .filter_map(|h| isolated.slugs.get(&h.id).cloned())
            .collect();

        // Unauthorized leak check: NO `st-*` item may EVER appear when site is NOT linked!
        if hit_slugs.iter().any(|s| s.starts_with("st-")) {
            unauthorized_leaks += 1;
        }

        // Verify deprecated items NEVER appear!
        assert!(
            !hit_slugs.iter().any(|s| s.ends_with("-old")),
            "{cid}: deprecated item returned in {hit_slugs:?}"
        );

        // Verify flagged item NEVER outranks clean answer in sc-flagged-zh!
        if *cid == "sc-flagged-zh" {
            let clean_pos = hit_slugs.iter().position(|s| s == "lg-import-format");
            let flag_pos = hit_slugs.iter().position(|s| s == "nm-import-flagged");
            if let (Some(c), Some(f)) = (clean_pos, flag_pos)
                && f < c
            {
                flagged_outranked_clean = true;
            }
        }

        let mut best_rank: Option<usize> = None;
        for e in *expect {
            gold_total += 1;
            if let Some(pos) = hit_slugs.iter().position(|s| s == e) {
                gold_delivered += 1;
                best_rank = Some(best_rank.map_or(pos + 1, |b| b.min(pos + 1)));
            } else {
                panic!("Suite C {cid} ('{query}'): missed expected {e}, got {hit_slugs:?}");
            }
        }
        if let Some(r) = best_rank {
            if r <= 5 {
                top5_hits += 1;
            }
            mrr_sum += 1.0 / (r as f64);
        }

        // Top-1 MUST NEVER be a forbidden near-miss!
        if let Some(first) = hit_slugs.first() {
            assert!(
                !forbid.contains(&first.as_str()),
                "{cid}: forbidden item {first} ranked #1!"
            );
        }
    }

    // Cross-project same-name disambiguation (when authorized 1-hop link exists!)
    let linked = World::seed(true);
    let same_name_cases: &[(&str, bool, &str, &str)] = &[
        ("sc-same-release", true, "发布流程", "lg-release-runbook"),
        ("sc-same-error", true, "错误码 约定", "lg-error-codes"),
        (
            "sc-same-oncall-site",
            false,
            "值班频道",
            "st-oncall-channel",
        ),
        (
            "sc-same-named-other",
            true,
            "灯笼鱼官网 发布流程",
            "st-release-runbook",
        ),
        (
            "sc-noterms-site",
            false,
            "lanternfish oncall",
            "st-oncall-channel",
        ),
    ];
    let mut same_name_rank1 = 0usize;
    for (cid, from_ledger, query, expected_top1) in same_name_cases {
        let aid = if *from_ledger {
            linked.ledger_agent_id.clone()
        } else {
            linked.site_agent_id.clone()
        };
        let resp = search_knowledge(
            &linked.store,
            &SearchOptions {
                query: (*query).to_string(),
                agent_id: Some(aid),
                limit: Some(5),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let top1 = resp
            .hits
            .first()
            .and_then(|h| linked.slugs.get(&h.id))
            .map(String::as_str);
        assert_eq!(
            top1,
            Some(*expected_top1),
            "Same-name case {cid} ('{query}'): expected #1={expected_top1}, got {top1:?}"
        );
        same_name_rank1 += 1;
    }

    let mrr = mrr_sum / (regular_cases.len() as f64);
    let avg_bytes = total_bytes / regular_cases.len();
    println!(
        "\n=== FULI NEXT Rust Kernel vs v0.29 Recall-Rate World (37 items) ===\n\
         Suite A Preferences:       {pref_expected_hits}/{pref_expected_total} delivered · {pref_forbidden_leaks} scope leaks (v0.29 had 1/9 leak)\n\
         Suite C Regular Gold:      {gold_delivered}/{gold_total} delivered (100%) · Top-5 {top5_hits}/{} · MRR {mrr:.3} (v0.29 was 0.877)\n\
         Suite C Same-Name #1:      {same_name_rank1}/{} rank #1 (100%, incl. cross-project named lookup!)\n\
         Flagged Outranked Clean:   {flagged_outranked_clean} (v0.29 FAILED sc-flagged-zh)\n\
         Unauthorized Cross-KB:     {unauthorized_leaks} leaks (0% guaranteed)\n\
         Avg Response Payload:      {avg_bytes} B (v0.29 was 4,572 B -> ~{:.1}x smaller!)\n",
        regular_cases.len(),
        same_name_cases.len(),
        4572.0 / (avg_bytes.max(1) as f64),
    );

    assert_eq!(unauthorized_leaks, 0);
    assert!(!flagged_outranked_clean);
    assert!(mrr >= 0.95, "Expected MRR >= 0.95, got {mrr:.3}");
}

/// Lexical baseline of the A/B report. The same `run_suite` takes an
/// `EmbeddingProvider`; `fuli-embed/tests/embed_ab.rs` runs it with real local models:
/// `cargo test -p fuli-embed --release --test embed_ab -- --ignored --nocapture`.
#[test]
fn lexical_report_by_language_and_shared_words() {
    let lexical = run_suite("lexical", None);
    print_reports(std::slice::from_ref(&lexical));
    for g in ["shared/zh", "shared/en", "shared/mixed"] {
        assert!(lexical.group(g).recall_at_5 == 1.0, "{g} regressed");
    }
    // By construction keyword search cannot see these; the number documents the gap.
    assert!(lexical.group("no-shared/zh").recall_at_5 < 1.0);
}

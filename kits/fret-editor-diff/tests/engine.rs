#![forbid(unsafe_code)]
use fret_editor_core::Rope;
use fret_editor_diff::*;
use unicode_segmentation::UnicodeSegmentation;

fn replay(a: &str, b: &str, opts: DiffOptions) -> DiffDocument {
    let (left, right) = (Rope::from(a), Rope::from(b));
    let doc = diff(&left, &right, opts);
    let mut r = left.clone();
    let undo = r
        .apply_change_set(&doc.to_change_set(&left, &right))
        .unwrap();
    assert_eq!(r, right, "{a:?} -> {b:?} {doc:?}");
    r.apply_change_set(&undo).unwrap();
    assert_eq!(r, left);
    doc
}
#[test]
fn shortest_script_against_lcs() {
    let cases: Vec<_> = (1..128usize)
        .map(|mask| {
            (0..mask.ilog2())
                .map(|i| if mask & (1 << i) == 0 { "a\n" } else { "b\n" })
                .collect::<String>()
        })
        .collect();
    for a in &cases {
        for b in &cases {
            let mut row = [0usize; 7];
            for x in a.lines() {
                let old = row;
                for (i, y) in b.lines().enumerate() {
                    row[i + 1] = if x == y {
                        old[i] + 1
                    } else {
                        row[i].max(old[i + 1])
                    }
                }
            }
            let d = replay(
                a,
                b,
                DiffOptions::default().with_algorithm(DiffAlgorithm::Myers),
            );
            let matched =
                a.lines().count() - d.hunks().iter().map(|h| h.base_lines.len()).sum::<usize>();
            assert_eq!(matched, row[b.lines().count()], "{a:?} -> {b:?}");
        }
    }
}
#[test]
fn differential_replay() {
    let mut seed = 739u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as usize
    };
    let pool = [
        "\n",
        "\r",
        "\r\n",
        "🧑🏾‍💻",
        "}\n",
        "a\r",
        "b\n",
        "e\u{301}",
        "{\n",
        "  ",
        "中",
        "\t\r\n",
    ];
    let mut random = || {
        (0..next() % 70)
            .map(|_| pool[next() % pool.len()])
            .collect::<String>()
    };
    for (a, b) in [
        ("", ""),
        ("a", ""),
        ("", "\n"),
        ("a\r\nb", "a\nb\n\n"),
        ("a\r", "a\r\n"),
        ("x\n \n", "x  \n\n"),
    ]
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .into_iter()
    .chain([(
        format!("{}last", "}\n\n".repeat(90)),
        format!("first\n{}", "\n}\n".repeat(100)),
    )])
    .chain((0..500).map(|_| (random(), random())))
    {
        for alg in [DiffAlgorithm::Myers, DiffAlgorithm::Histogram] {
            let opts = DiffOptions::default().with_algorithm(alg);
            let d = replay(&a, &b, opts);
            assert!(!d.was_truncated());
            for context in [0, 3] {
                assert_eq!(
                    apply_patch(&a, &d.format_unified_diff(d.base(), d.target(), context)),
                    b
                );
            }
            replay(&a, &b, opts.with_ignore_trailing_whitespace(true));
            let mut s = DiffStepper::new(d.base(), d.target(), opts);
            let mut prev = 0;
            loop {
                match s.step(7) {
                    DiffStepStatus::Finished(other) => {
                        assert_eq!(d, other);
                        break;
                    }
                    DiffStepStatus::InProgress {
                        completed_units,
                        estimated_units,
                    } => {
                        assert_eq!(completed_units, prev + 7);
                        assert!(estimated_units > completed_units);
                        prev = completed_units
                    }
                }
            }
            for tight in [opts.with_max_ops(1), opts.with_max_bytes(1)] {
                assert!(replay(&a, &b, tight).was_truncated() || a == b)
            }
        }
    }
}
#[test]
fn boundaries_and_limits() {
    let d = replay("e\u{301} and 👩‍💻\r\n", "e and 👨‍💻\n", DiffOptions::default());
    let pair = &d.pairs()[d.hunks()[0].intraline.start];
    for (text, runs) in [
        (d.base().to_string(), &d.base_spans()[pair.base.clone()]),
        (
            d.target().to_string(),
            &d.target_spans()[pair.target.clone()],
        ),
    ] {
        let mut pos = 0;
        for span in runs {
            assert_eq!(span.range.start, pos);
            assert!(text.grapheme_indices(true).any(|(i, _)| i == pos));
            pos = span.range.end
        }
        assert_eq!(pos, text.len());
    }
    let s = "a".repeat(200 * 1024);
    for (a, opts) in [
        (s.as_str(), DiffOptions::default()),
        (
            "abcdef",
            DiffOptions::default().with_intraline_limits(100, 3),
        ),
    ] {
        let d = replay(a, "abc", opts);
        assert!(!d.was_truncated());
        assert!(d.pairs()[d.hunks()[0].intraline.start].base.is_empty());
    }
}
#[test]
fn patch_plans_and_unified() {
    let d = replay(
        "old\nsame\ntail",
        "new\nsame\nlast\n",
        DiffOptions::default(),
    );
    let (a, b) = (d.base(), d.target());
    let [x, y] = [HunkId::new(0), HunkId::new(1)];
    assert_eq!(
        d.plan_accept_hunk(x, a, b)
            .unwrap()
            .apply(&a.to_string())
            .unwrap(),
        "new\nsame\ntail"
    );
    assert_eq!(
        d.plan_reject_hunk(y, a, b)
            .unwrap()
            .apply(&b.to_string())
            .unwrap(),
        "new\nsame\ntail"
    );
    assert_eq!(
        d.plan_accept_hunks(&[y, x], a, b).unwrap(),
        d.to_change_set(a, b)
    );
    assert_eq!(
        d.plan_accept_hunks(&[x, x], a, b),
        Err(DiffError::DuplicateHunk(x))
    );
    assert_eq!(
        d.plan_reject_hunk(HunkId::new(9), a, b),
        Err(DiffError::UnknownHunk(HunkId::new(9)))
    );
    assert_eq!(d.plan_reject_hunk(x, b, a), Err(DiffError::StaleSnapshot));
    assert_eq!(
        d.format_unified_diff(a, b, 1),
        "@@ -1,3 +1,3 @@\n-old\n+new\n same\n-tail\n\\ No newline at end of file\n+last\n"
    );
    assert_eq!(d.format_unified_diff(a, b, 0).matches("@@ -").count(), 2);
}

#[test]
fn cuts_mid_search_and_long_nonlocal_matches() {
    let a = format!("{}{}", "A\n".repeat(120), "B\n".repeat(95));
    let b = format!("{}{}", "B\n".repeat(95), "A\n".repeat(120));
    for mode in [DiffAlgorithm::Myers, DiffAlgorithm::Histogram] {
        let options = DiffOptions::default().with_algorithm(mode);
        let doc = replay(&a, &b, options);
        assert_eq!(
            doc.hunks()
                .iter()
                .map(|h| h.base_lines.len())
                .sum::<usize>(),
            95
        );
        for limit in [0, 1, 1000, 4097] {
            let opts = options.with_max_ops(limit);
            let d = replay(&a, &b, opts);
            assert!(d.was_truncated());
            let mut worker = DiffStepper::new(d.base(), d.target(), opts);
            loop {
                match worker.step(1) {
                    DiffStepStatus::InProgress {
                        completed_units, ..
                    } => assert!(completed_units < limit),
                    DiffStepStatus::Finished(actual) => {
                        assert_eq!(actual, d);
                        break;
                    }
                }
            }
        }
    }
}
#[test]
fn mixed_endings_at_leaf_and_block_edges() {
    for size in [511, 1023, 4095, 4096, 4097, 8191] {
        let prefix = "x".repeat(size);
        let left = format!("{prefix}\r\nα \t\r\r\nb\n");
        let right = format!("{prefix}\r\nα\u{2003}\r\r\nβ\n");
        let d = replay(
            &left,
            &right,
            DiffOptions::default().with_ignore_trailing_whitespace(true),
        );
        assert_eq!(d.hunks()[0].base_bytes.start, size + 2);
        assert_eq!(d.hunks()[0].base_lines, 1..2);
        assert_eq!(d.hunks()[1].target_lines, 3..4);
    }
}

#[test]
fn bounded_scratch_for_distant_frontiers_and_huge_lines() {
    let a = Rope::from("a\n".repeat(600));
    let b = Rope::from("b\n".repeat(600));
    let options = DiffOptions::default()
        .with_algorithm(DiffAlgorithm::Myers)
        .with_intraline_limits(0, 0);
    let search = allocation_counter::measure(|| {
        let result = diff(&a, &b, options);
        assert!(!result.was_truncated());
        assert_eq!(result.hunks().len(), 1);
    });
    assert!(search.bytes_max < 1024 * 1024);
    let huge = Rope::from("0".repeat(200 * 1024));
    let target = Rope::from("1");
    let measured = allocation_counter::measure(|| {
        let result = diff(&huge, &target, DiffOptions::default());
        assert!(!result.was_truncated());
    });
    assert!(measured.bytes_max < 256 * 1024);
    let rejected = allocation_counter::measure(|| {
        let result = diff(&huge, &target, options.with_max_bytes(1024));
        assert!(result.was_truncated());
    });
    assert!(rejected.bytes_max < 16 * 1024);
    eprintln!(
        "peak bytes: disjoint {}, minified {}, coarse {}",
        search.bytes_max, measured.bytes_max, rejected.bytes_max
    );
}

fn apply_patch(base: &str, patch: &str) -> String {
    let mut lines = base.split_inclusive('\n');
    let mut cursor = 0;
    let mut out = String::new();
    let mut rows = patch.split_inclusive('\n').peekable();
    while let Some(header) = rows.next() {
        let counts: Vec<usize> = header
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|s| s.parse().ok())
            .collect();
        let [a, n, b, m]: [usize; 4] = counts.try_into().unwrap();
        while cursor < a - usize::from(n != 0) {
            out.push_str(lines.next().unwrap());
            cursor += 1;
        }
        assert_eq!(b, out.split_inclusive('\n').count() + usize::from(m != 0));
        let mut used = [0, 0];
        while rows.peek().is_some_and(|r| !r.starts_with("@@")) {
            let (prefix, mut payload) = rows.next().unwrap().split_at(1);
            if rows.next_if_eq(&"\\ No newline at end of file\n").is_some() {
                payload = payload.strip_suffix('\n').unwrap();
            }
            if prefix != "+" {
                assert_eq!(lines.next(), Some(payload));
                cursor += 1;
                used[0] += 1;
            }
            if prefix != "-" {
                out.push_str(payload);
                used[1] += 1;
            }
        }
        assert_eq!(used, [n, m]);
    }
    out.extend(lines);
    out
}
#[test]
fn physical_lf_patch_round_trip() {
    let cases = [
        "",
        "a\r",
        "a\r\n",
        "a\rb\r\nc\rd",
        "a\rb\r\nC\rd\n",
        "a\r\r\n\n",
        "a\n",
        "a\rb\r",
        "a\r\nx\r\ny\r",
    ];
    for a in cases {
        for b in cases {
            let d = replay(a, b, DiffOptions::default());
            for context in [0, 1, 3] {
                let p = d.format_unified_diff(d.base(), d.target(), context);
                assert_eq!(apply_patch(a, &p), b, "{p:?}");
            }
        }
    }
    let d = replay("a\r", "a\r\n", DiffOptions::default());
    assert_eq!(
        d.format_unified_diff(d.base(), d.target(), 0),
        "@@ -1,1 +1,1 @@\n-a\r\n\\ No newline at end of file\n+a\r\n"
    );
}
#[test]
fn cooperative_histogram_and_cluster_fence() {
    let input = (0..10000).map(|n| format!("row{n}\n")).collect::<String>();
    let a = Rope::from(input.as_str());
    let b = Rope::from(input.replace("row", "new"));
    let mut stepper = DiffStepper::new(&a, &b, DiffOptions::default().with_max_ops(50000));
    for i in 1..50000 {
        assert!(
            matches!(stepper.step(1),DiffStepStatus::InProgress{completed_units,..} if completed_units==i)
        );
    }
    assert!(matches!(stepper.step(1),DiffStepStatus::Finished(d) if d.was_truncated()));
    let giant = format!("x{}", "\u{301}".repeat(24000));
    let d = replay(
        &giant,
        "x",
        DiffOptions::default().with_intraline_limits(65536, 10),
    );
    assert!(d.pairs()[d.hunks()[0].intraline.start].base.is_empty());
}

#[test]
fn last_unit_releases_flat_highlights_in_constant_allocations() {
    let lines = |prefix| {
        Rope::from(
            (0..3000)
                .map(|i| format!("{prefix}{i}\nkeep{i}\n"))
                .collect::<String>(),
        )
    };
    let (a, b) = (lines('a'), lines('b'));
    let mut baseline = DiffStepper::new(&a, &b, DiffOptions::default());
    let mut ops = 0;
    loop {
        match baseline.step(1) {
            DiffStepStatus::Finished(doc) => {
                assert_eq!(doc.pairs().len(), 3000);
                assert!(doc.base_spans().len() >= 3000);
                break;
            }
            DiffStepStatus::InProgress {
                completed_units, ..
            } => ops = completed_units,
        }
    }
    let mut worker = DiffStepper::new(&a, &b, DiffOptions::default().with_max_ops(ops));
    assert!(matches!(
        worker.step(ops - 1),
        DiffStepStatus::InProgress { .. }
    ));
    let stats = allocation_counter::measure(|| {
        let DiffStepStatus::Finished(doc) = worker.step(1) else {
            panic!()
        };
        assert!(doc.was_truncated());
        assert!(doc.pairs().is_empty());
    });
    assert!(
        stats.count_total <= 8 && stats.count_total as i64 - stats.count_current < 32,
        "{stats:?}"
    );
}

#[test]
fn materialization_preflight_handles_shared_ropes_and_aggregate_edits() {
    let mut huge = Rope::from("x");
    for _ in 0..(usize::BITS - 2).min(42) {
        huge = Rope::try_concat(huge.clone(), huge).unwrap();
    }
    let empty = Rope::from("");
    let opts = DiffOptions::default().with_max_output_bytes(4);
    let err = Err(DiffError::OutputBudgetExceeded {
        required_bytes: huge.len_bytes(),
        max_bytes: 4,
    });
    let d = diff(&empty, &huge, opts);
    let id = HunkId::new(0);
    assert_eq!(d.try_to_change_set(&empty, &huge), err);
    assert_eq!(d.plan_accept_hunk(id, &empty, &huge), err);
    assert_eq!(d.plan_accept_hunks(&[id], &empty, &huge), err);
    assert_eq!(
        diff(&huge, &empty, opts).plan_reject_hunk(id, &huge, &empty),
        err
    );
    let m = merge_three_way(
        &empty,
        &empty,
        &huge,
        MergeOptions::default().with_diff(opts),
    );
    assert_eq!(m.plan_against_base(&[]), err);
    assert_eq!(m.plan_against_ours(&[]), err);
    let d = diff(&Rope::from("a\nx\nb\n"), &Rope::from("aa\nx\nbb\n"), opts);
    assert!(d.plan_accept_hunk(id, d.base(), d.target()).is_ok());
    assert_eq!(
        d.plan_accept_hunks(&[id, HunkId::new(1)], d.base(), d.target()),
        Err(DiffError::OutputBudgetExceeded {
            required_bytes: 6,
            max_bytes: 4
        })
    );
    let m = merge_three_way(
        &empty,
        &Rope::from("123"),
        &Rope::from("456"),
        MergeOptions::default().with_diff(opts),
    );
    assert_eq!(
        m.plan_against_ours(&[(ConflictId::new(0), MergeResolution::BothOursFirst)]),
        Err(DiffError::OutputBudgetExceeded {
            required_bytes: 6,
            max_bytes: 4
        })
    );
}

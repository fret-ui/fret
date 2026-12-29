#![forbid(unsafe_code)]
use fret_editor_core::Rope;
use fret_editor_diff::*;
fn merge(a: &str, b: &str, c: &str) -> MergeDocument {
    merge_three_way(
        &Rope::from(a),
        &Rope::from(b),
        &Rope::from(c),
        MergeOptions::default(),
    )
}
#[test]
fn clean() {
    for (base, ours, theirs, expected) in [
        ("a\nb\nc", "X\nb\nc", "a\nb\nZ", "X\nb\nZ"),
        ("a\nb\nc", "X\nb\nc", "a\nY\nc", "X\nY\nc"),
        ("a\nb", "X\na\nb", "A\nb", "X\nA\nb"),
        ("a\nb", "a\nnew\nb", "a\nnew\nb", "a\nnew\nb"),
        ("a\nb\nc", "a\nc", "a\nb\nZ", "a\nZ"),
        ("a\r\nb", "a\r\nc", "a\r\nc", "a\r\nc"),
        ("", "abc", "abc", "abc"),
        ("a", "", "", ""),
        ("", "", "z", "z"),
    ] {
        let m = merge(base, ours, theirs);
        assert_eq!(m.conflict_count(), 0, "{m:?}");
        assert_eq!(m.render_with_conflict_markers(["A", "B", "C"]), expected);
        assert_eq!(
            m.plan_against_base(&[]).unwrap().apply(base).unwrap(),
            expected
        );
        assert_eq!(
            m.plan_against_ours(&[]).unwrap().apply(ours).unwrap(),
            expected
        );
    }
}
#[test]
fn choices() {
    let m = merge("a\nb\nc", "a\nx\nc", "a\ny\nc");
    let id = ConflictId::new(0);
    assert_eq!(
        m.render_with_conflict_markers(["local", "base", "remote"]),
        "a\n<<<<<<< local\nx\n||||||| base\nb\n=======\ny\n>>>>>>> remote\nc"
    );
    assert_eq!(
        m.plan_against_base(&[]),
        Err(DiffError::UnresolvedConflict(id))
    );
    use MergeResolution::*;
    for (choice, resolved) in [
        (Ours, "x\n"),
        (Theirs, "y\n"),
        (BothOursFirst, "x\ny\n"),
        (BothTheirsFirst, "y\nx\n"),
        (Custom("z\r\n".into()), "z\r\n"),
    ] {
        let choices = [(id, choice)];
        let expected = format!("a\n{resolved}c");
        assert_eq!(
            m.plan_against_base(&choices)
                .unwrap()
                .apply("a\nb\nc")
                .unwrap(),
            expected
        );
        assert_eq!(
            m.plan_against_ours(&choices)
                .unwrap()
                .apply("a\nx\nc")
                .unwrap(),
            expected
        );
    }
    assert_eq!(merge("", "x", "y").conflict_count(), 1);
    assert_eq!(merge("a\nb\nc\n", "X\nc\n", "a\nY\n").conflict_count(), 1);
    assert_eq!(merge("a\nb\nc\n", "", "a\nX\nb\nc\n").conflict_count(), 1);
}

#[test]
fn convergent_lines_at_the_edge_of_adjacent_replacements() {
    let m = merge("a\nb\nc\n", "A\nB\nc\n", "a\nB\nC\n");
    assert_eq!(m.conflict_count(), 0);
    assert_eq!(
        m.render_with_conflict_markers(["ours", "base", "theirs"]),
        "A\nB\nC\n"
    );
    let m = merge("a\nb\nc\n", "A\nB\nc\n", "a\nx\nC\n");
    assert!(matches!(&m.regions()[1],MergeRegion::Conflict{base_lines,..} if *base_lines==(1..2)));
    assert_eq!(
        m.plan_against_ours(&[(ConflictId::new(0), MergeResolution::Theirs)])
            .unwrap()
            .apply("A\nB\nc\n")
            .unwrap(),
        "A\nx\nC\n"
    );
}

fn require_decision(base: &str, a: &str, b: &str) {
    for (ours, theirs) in [(a, b), (b, a)] {
        let m = merge(base, ours, theirs);
        assert_eq!(m.conflict_count(), 1, "{m:?}");
        for (choice, expected) in [
            (MergeResolution::Ours, ours),
            (MergeResolution::Theirs, theirs),
        ] {
            assert_eq!(
                m.plan_against_ours(&[(ConflictId::new(0), choice.clone())])
                    .unwrap()
                    .apply(ours)
                    .unwrap(),
                expected
            );
            assert_eq!(
                m.plan_against_base(&[(ConflictId::new(0), choice)])
                    .unwrap()
                    .apply(base)
                    .unwrap(),
                expected
            );
        }
    }
}
#[test]
fn delimiter_dependencies() {
    for e in ["\n", "\r", "\r\n"] {
        require_decision(&format!("a{e}"), "a", &format!("a{e}b\n"));
    }
    require_decision("a\nb\n", "A\rb\n", "a\n\n");
    require_decision("a\nb\n", "x\ra\nb\n", "\nb\n");
    require_decision("a\nb", "a\r\nb", "a\nB");
}
#[test]
fn insertion_shared_with_replacement_edge() {
    require_decision("a\nb\n", "a\nx\nb\n", "A\nx\nb\n");
    require_decision("a\nb\n", "x\na\nb\n", "x\nA\nb\n");
    require_decision("a\n", "a\nx\n", "A\nx\n");
    require_decision("a\n", "a\nx", "A\nx\n");
    require_decision("a\nb\n", "a\nx\ny\nz\nb\n", "A\nx\ny\nb\n");
}
#[test]
fn budget_never_masks_a_conflict() {
    let base = Rope::from("a\n");
    let a = Rope::from("a\nx\ny\n");
    let b = Rope::from("a\nx\n");
    for bytes in [0, 1024, 2000, 2056, 4096, 65536] {
        for ops in 0..64 {
            let o = MergeOptions::default().with_diff(
                DiffOptions::default()
                    .with_max_bytes(bytes)
                    .with_max_ops(ops),
            );
            for (x, y) in [(&a, &b), (&b, &a)] {
                assert_eq!(merge_three_way(&base, x, y, o).conflict_count(), 1);
                for z in [&base, x] {
                    assert_eq!(merge_three_way(&base, x, z, o).conflict_count(), 0);
                }
            }
        }
    }
}

#[test]
fn aligned_splits_preserve_logical_delimiters() {
    let convergent = merge("a\nb\n", "A\r\nB\r\n", "A\r\nB\r\n");
    assert_eq!(convergent.conflict_count(), 0);
    assert_eq!(
        convergent
            .plan_against_base(&[])
            .unwrap()
            .apply("a\nb\n")
            .unwrap(),
        "A\r\nB\r\n"
    );
    require_decision("a\nb\n", "A\rb\n", "X\n\n");
    require_decision("a\nb\n", "A\r\nb\n", "X\nY\n");
}
#[test]
fn touching_additions_include_interior_lines() {
    for (base, a, b) in [
        ("a\nb\n", "A\nx\nb\n", "a\nx\nB\n"),
        ("a\nb\n", "a\nx\nb\n", "A\nx\ny\nb\n"),
        ("a\n", "x\na\n", "A\nx\ny\n"),
        ("a\n", "a\nx\n", "A\nx\ny\n"),
        ("a\nb\n", "x\nb\n", "a\nx\n"),
    ] {
        require_decision(base, a, b);
    }
    let clean = merge("a\nb\n", "A\nb\n", "a\nB\n");
    assert_eq!(clean.conflict_count(), 0);
    assert_eq!(
        clean
            .plan_against_base(&[])
            .unwrap()
            .apply("a\nb\n")
            .unwrap(),
        "A\nB\n"
    );
}

#[test]
fn empty_edits_cannot_bridge_cr_and_lf() {
    for (base, a, b) in [
        ("a\nb\nc\nd\n", "X\ra\nc\n\n", "b\nd\n"),
        ("a\nb\n", "X\ra\n\n", "b\n"),
        ("a\nb\nc\nd\n", "X\ra\nb\nc\n\n", "d\n"),
        ("a\nb\nc\n", "X\ra\n\n", "b\nc\n"),
    ] {
        for algorithm in [DiffAlgorithm::Histogram, DiffAlgorithm::Myers] {
            for (ours, theirs) in [(a, b), (b, a)] {
                let m = merge_three_way(
                    &Rope::from(base),
                    &Rope::from(ours),
                    &Rope::from(theirs),
                    MergeOptions::default()
                        .with_diff(DiffOptions::default().with_algorithm(algorithm)),
                );
                assert_eq!(m.conflict_count(), 1, "{m:?}");
                for (decision, expected) in [
                    (MergeResolution::Ours, ours),
                    (MergeResolution::Theirs, theirs),
                ] {
                    let choices = [(ConflictId::new(0), decision)];
                    assert_eq!(
                        m.plan_against_base(&choices).unwrap().apply(base).unwrap(),
                        expected
                    );
                    assert_eq!(
                        m.plan_against_ours(&choices).unwrap().apply(ours).unwrap(),
                        expected
                    );
                }
            }
        }
    }
}
#[test]
fn joined_delimiters_stop_at_safe_conflict_boundary() {
    let base = "a\nb\nc\n";
    let ours = "A\r\nB\nX\n";
    let m = merge(base, ours, "a\nb\nY\n");
    assert_eq!(m.conflict_count(), 1);
    assert!(
        matches!(&m.regions()[1],MergeRegion::Conflict { base_lines, .. } if *base_lines == (2..3))
    );
    let choose = [(ConflictId::new(0), MergeResolution::Theirs)];
    assert_eq!(
        m.plan_against_base(&choose).unwrap().apply(base).unwrap(),
        "A\r\nB\nY\n"
    );
    assert_eq!(
        m.plan_against_ours(&choose).unwrap().apply(ours).unwrap(),
        "A\r\nB\nY\n"
    );
}

#[test]
fn expanded_conflict_rechecks_preceding_cr_boundary_to_fixpoint() {
    let base = "a\nz\nb\n\nq\rc\nf\ng\nd\n";
    let ours = "P\ra\nb\nX\rc\ng\n\n";
    let theirs = "z\n\nq\rf\nd\n";
    for algorithm in [DiffAlgorithm::Histogram, DiffAlgorithm::Myers] {
        for (a, b) in [(ours, theirs), (theirs, ours)] {
            let mut opts = MergeOptions::default();
            opts.diff.algorithm = algorithm;
            let m = merge_three_way(&Rope::from(base), &Rope::from(a), &Rope::from(b), opts);
            assert!(m.conflict_count() >= 1);
            // Conflict IDs must remain strictly contiguous starting from 0.
            let ids: Vec<_> = m
                .regions()
                .iter()
                .filter_map(|r| match *r {
                    MergeRegion::Conflict { id, .. } => Some(id.get()),
                    MergeRegion::Clean { .. } => None,
                })
                .collect();
            assert_eq!(ids, (0..m.conflict_count()).collect::<Vec<_>>());
            for choice in [MergeResolution::Ours, MergeResolution::Theirs] {
                let decisions: Vec<_> = (0..m.conflict_count())
                    .map(|i| (ConflictId::new(i), choice.clone()))
                    .collect();
                let from_base = m
                    .plan_against_base(&decisions)
                    .unwrap()
                    .apply(base)
                    .unwrap();
                let from_ours = m.plan_against_ours(&decisions).unwrap().apply(a).unwrap();
                assert_eq!(from_base, from_ours);
                // Must NEVER synthesize a spurious CRLF by fusing P\r with a leading \n.
                assert!(
                    !from_base.contains("\r\n"),
                    "unexpected synthetic CRLF for {algorithm:?}: {from_base:?}"
                );
            }
        }
    }
}

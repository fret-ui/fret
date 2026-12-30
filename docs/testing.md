# Testing `.fret` contracts

Use `@fret(1)` modules with an exact lowercase `fret.toml` and pinned host
inputs. Keep fixtures reproducible by injecting time, assets, initial values,
and input. Use the smallest test that reaches the contract altered by the
change. Source acceptance, binary verification, mounted behavior, and rendered
output each have their own observable results. [Language specification](fret-language-spec.md) | [Package and ABI specification](fret-pkg-abi-spec.md) | [Workspace verification](../AGENTS.md#verification)

## Source and binary contracts

Run these commands from the repository root.

| Change | Run | What to check |
| --- | --- | --- |
| Grammar and recovery | `cargo nextest run -p fret-syntax` | Reconstruct original bytes, including malformed input. Check diagnostic byte ranges, revision handling, and incremental recovery. |
| Package, skin, and binding contracts | `cargo nextest run -p fret-compiler --test integration -E 'test(/^(exemplars|structure|semantics|source_lints)::/)'` | Check the entry, declared host inputs, slot and port contracts, `when` precedence, and the allowed properties of exported parts. Pin the diagnostic for each rejected source. |
| Formatting | `cargo nextest run -p fret-compiler --test integration format::` | Check idempotence, comment preservation, and successful compilation after formatting. |
| Sensitive editors and path privacy | `cargo nextest run -p fret-data --features hot-reload --test suite --test binary --test integration` and `cargo nextest run -p fret-host --test suite password_privacy` for clipboard copy/cut | Check masked semantics, blocked copy/cut and one-shot submit authorization. Deny sandbox mounts, reads, writes and `KeyedTable` imports even with explicit grants. Promote a live path to `PathPrivacy::Secret` and verify that only trusted secret editors retain read access and that animation `restart` triggers stop. |
| `.fretb` and `.fretpak` verification | `cargo nextest run -p fret-loader --test container_and_bus --test adversarial_abi_v1` | Check headers, order, digests, exact types and resource bounds. Reject nominal kind 4 and nonzero reserved fields. Check that opcode `0x1F` yields `E610` for Mod owners and `E611` for App owners. Verify `ROM_NODE_SECRET` stays at bit 2 and tighter limits preserve earlier rejections. |
| Mod ABI evolution | `cargo nextest run -p fret-compiler --test integration semver_check::` | Diff exported parts, capability masks, token ABIs, and the host schema. Check compatible additions and the diagnostics for removals, narrowing, or retyping. |
| Shipped source and documentation | `python3 tools/check_boundaries.py` and `python3 tools/check_docs.py` | Check that authored registries and demos use the v1 syntax. Resolve repository-relative Markdown links and anchors, including links inside skill packages. |
| AI authoring references | `cargo nextest run -p fret-compiler --test registries ai_eval_references::` | Discover every task directory and format and compile each reference. Verify accepted App bundles and require the specified diagnostic with no emitted bundle for rejected inputs, including `E205` for invalid action payloads. |

The reference test exercises the compiler and loader. The eval rubric also
calls for mounted checks, including a host wire round-trip for the action
probe. [AI authoring eval](ai-authoring-eval/README.md)

## Retained behavior and rendering

| Change | Run | What to check |
| --- | --- | --- |
| Reload, restricted mounts, and portals | `cargo nextest run -p fret-data --test integration -E 'test(/^(instance_reload|native_phase_a_gpu|native_portal_admission)::/)'` | Exercise reuse of keyed nodes and eligible edits. Test the resource ceiling and one step above it, with exiting branches and other mounts on the surface. Check the prior tree, values, focus, and reservations after a rejected update. |
| Windowed rows and mixed values | `cargo nextest run -p fret-data --test integration -E 'test(/^(native_virtual_audit|native_consensus)::/)'` | Move business keys, recycle slots, and reject receipts for stale occupants. Check mixed selection and uniformly null selection. |
| Semantic projection | `cargo nextest run -p fret-a11y --test suite` | Exercise a controller through independent skins. Check incremental AccessKit updates for live labels and descriptions, including attached tooltip removal. Verify focus and the active descendant after a row slot changes occupant. |
| Input diagnostics | `cargo nextest run -p fret-devtools --test why_not` | On the same hit path, exercise scroll containment at an edge and at zero overflow. Inspect the per-axis decision in `RoutingTrace` and the Why-Not Inspector. |
| Retained heap | `cargo nextest run -p fret-core --test authored_tree_heap` | Check the 10,000-node fixture before and after layout, as well as allocation-free hot style updates and scroll and clip queries. |
| Themed paint ABI | `cargo nextest run -p fret-render --test paint_payload` | Check the storage-buffer layout, independent payloads for one component under two themes, stable indices, and upload reuse on warmed frames. |
| Registry delivery | `cargo nextest run --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity` | Check embedded assets against their physical source packages. Keep story fixtures outside production dependencies. |

Use CPU previews for hostless layout, semantics, and paint checks. For changes
to rendering, layout, or skins, run the real-adapter `gpu-goldens` job's tests,
including `pixel_tests`, `vello_layer`, `pixel_goldens`, and the renderer upload,
atlas, and shader regressions. Inspect the rendered PNGs and diffs and verify the
heap, allocation, and ABI budgets. Replay the pinned fuzz corpus for regressions
in parser recovery, sandboxing, or retained state transitions. [CI gates](../.github/workflows/ci.yml) | [Verification layers](architecture.md#retained-state-interaction-and-verification)

Organize new integration tests as submodules inside each crate's existing suite binary (`tests/suite/main.rs`, `tests/skins/main.rs`, `tests/controls/main.rs`, or `tests/waves/main.rs`) and share harness helpers through `common.rs`. Reserve top-level `tests/*.rs` binaries for CI- or doc-pinned `--test <name>` targets, feature-gated suites, and tests that install a global `allocation_counter` allocator so workspace link times stay bounded.

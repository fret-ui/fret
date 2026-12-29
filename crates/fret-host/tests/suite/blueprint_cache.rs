use std::{env, fs, process::Command};

use super::package;

// Exercise the same example helper as nextest, with independent RAM caches.
#[test]
fn cross_process_source_fidelity_and_recovery() {
    const CHILD: &str = "FRET_CACHE_FIXTURE_CHILD";
    const SOURCE: &str = "@fret(1)\nexport component Main() { frame &body(w: 40px) }";
    if env::var_os(CHILD).is_some() {
        let compile = |source| package::compile("main.fret", &[("main.fret", source)], &[], &[]);
        let blueprint = compile(SOURCE).unwrap();
        assert_eq!(
            blueprint.source_snapshot(0).unwrap().bytes(),
            SOURCE.as_bytes()
        );
        assert!(
            blueprint
                .projected_sources()
                .any(|span| span.file_id == 0 && span.len > 0)
        );
        let module = blueprint.compile(&[]).unwrap();
        let repeat = compile(SOURCE).unwrap().compile(&[]).unwrap();
        assert_eq!(module.fretb_bytes().unwrap(), repeat.fretb_bytes().unwrap());
        assert!(compile("@fret(1)\nexport component Main() {").is_err());
        println!("cache fixture complete");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("fret-ui-icons")).unwrap();
    let namespaces = || {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("fret-example-blueprints-")
            })
            .collect::<Vec<_>>()
    };
    let run = |flag: Option<&str>| {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.env(CHILD, "1")
            .env("CARGO_TARGET_DIR", root)
            .env("FRET_REGISTRIES_DIR", root);
        if let Some(flag) = flag {
            cmd.env(flag, "1");
        }
        let output = cmd
            .args([
                "--exact",
                "blueprint_cache::cross_process_source_fidelity_and_recovery",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("cache fixture complete"),
            "{output:?}"
        );
    };
    for flag in ["FRET_NO_TEST_CACHE", "FRET_WORKBENCH_STACK_CHILD"] {
        run(Some(flag));
        assert!(namespaces().is_empty());
    }
    run(None);
    if !package::cache_enabled() {
        assert!(namespaces().is_empty());
        return;
    }
    let namespaces = namespaces();
    let [namespace] = namespaces.as_slice() else {
        panic!("expected one cache namespace, got {namespaces:?}");
    };
    let generations: Vec<_> = fs::read_dir(namespace)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    let [cache] = generations.as_slice() else {
        panic!("expected one executable generation, got {generations:?}");
    };
    let entries = || {
        fs::read_dir(cache)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "fretb"))
            .collect::<Vec<_>>()
    };
    let images = entries();
    assert_eq!(images.len(), 1, "only successful compilations are cached");
    let image = &images[0];
    let bytes = fs::read(image).unwrap();
    let timestamp = image.metadata().unwrap().modified().unwrap();
    run(None);
    assert_eq!(
        image.metadata().unwrap().modified().unwrap(),
        timestamp,
        "a hit must not republish"
    );
    fs::write(image, b"truncated").unwrap();
    run(None);
    assert_eq!(fs::read(image).unwrap(), bytes);
    fs::write(image.with_extension("meta"), b"truncated").unwrap();
    run(None);
    assert!(image.with_extension("meta").metadata().unwrap().len() > 32);
    fs::write(root.join("fret-ui-icons/new.bin"), b"revision").unwrap();
    run(None);
    assert_eq!(entries().len(), 2, "registry changes invalidate the image");
}

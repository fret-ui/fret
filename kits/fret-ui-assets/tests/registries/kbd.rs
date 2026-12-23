use std::time::Duration;

use fret_core::{Direction, NodeId, ShortcutPlatform};
use fret_data::DataStore;
use fret_test::FretTester;

use crate::craft_harness::required_text;

use super::fixtures::mount_registry_fixture;

#[test]
fn kbd_structured_binding_inherits_platform_unless_overridden() {
    let mut store = DataStore::new();
    store.set_system_locale(Some("en"), Direction::Ltr);
    let mut ui = mount_registry_fixture(
        "app",
        "Scene",
        r#"@fret(1)
import { Kbd, shortcut_platform } from "@fret_ui/app"

export component Scene() {
    col {
        Kbd(binding: { chord: { key: "K", primary: true } })
        row {
            provide shortcut_platform: .MacOs
            Kbd(binding: { chord: { key: "J", primary: true } })
            Kbd(binding: { chord: { key: "L", primary: true }, mac: false })
        }
        row {
            provide shortcut_platform: .Control
            Kbd(binding: { chord: { key: "M", primary: true } })
            Kbd(binding: { chord: { key: "N", primary: true }, mac: true })
        }
    }
}
"#
        .into(),
        (420.0, 300.0),
        store,
    );
    for host in [
        ShortcutPlatform::Windows,
        ShortcutPlatform::MacOs,
        ShortcutPlatform::Linux,
    ] {
        ui.tree.set_shortcut_platform(host);
        ui.pump(Duration::ZERO).unwrap();
        crate::craft_harness::capture_fixture(&mut ui, &format!("kbd-{host:?}.png"));
        if host == ShortcutPlatform::MacOs {
            keycap(&ui, "⌘K", "Command K", Some("Meta+K"));
        } else {
            keycap(&ui, "Ctrl+K", "Control K", Some("Control+K"));
        }
        keycap(&ui, "⌘J", "Command J", Some("Meta+J"));
        keycap(&ui, "Ctrl+L", "Control L", Some("Control+L"));
        keycap(&ui, "Ctrl+M", "Control M", Some("Control+M"));
        keycap(&ui, "⌘N", "Command N", Some("Meta+N"));
    }
}

#[test]
fn kbd_tracks_the_host_platform_and_locale_in_place() {
    let mut store = DataStore::new();
    store.set_system_locale(Some("en"), Direction::Rtl);
    let mut ui = mount_registry_fixture(
        "app",
        "Scene",
        r#"@fret(1)
import { Kbd, shortcut_platform } from "@fret_ui/app"

export component Scene() {
    col(gap: 8dp) {
        Kbd(chord: "Primary+K")
        Kbd(chord: "Primary+K Primary+ArrowUp")
        Kbd(chord: "Primary++")
        Kbd(label: "Verbatim", accessible_label: "Custom label")
        Kbd(binding: { chord: { key: "Escape", primary: true }, mac: true })
        row {
            provide shortcut_platform: .MacOs
            Kbd(chord: "Primary+J")
            Kbd(chord: "Primary+L", platform: .Control)
        }
    }
}
"#
        .into(),
        (420.0, 300.0),
        store,
    );
    ui.tree.set_shortcut_platform(ShortcutPlatform::Windows);
    ui.pump(Duration::ZERO).unwrap();

    let auto = keycap(&ui, "Ctrl+K", "Control K", Some("Control+K"));
    keycap(
        &ui,
        "Ctrl+K Ctrl+↑",
        "Control K, then Control Up Arrow",
        None,
    );
    keycap(&ui, "Ctrl++", "Control Plus", Some("Control+plus"));
    keycap(&ui, "Verbatim", "Custom label", None);
    keycap(&ui, "⌘Esc", "Command Escape", Some("Meta+Escape"));
    keycap(&ui, "⌘J", "Command J", Some("Meta+J"));
    keycap(&ui, "Ctrl+L", "Control L", Some("Control+L"));

    ui.tree.set_shortcut_platform(ShortcutPlatform::MacOs);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(keycap(&ui, "⌘K", "Command K", Some("Meta+K")), auto);

    ui.store.set_system_locale(Some("fr"), Direction::Rtl);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(keycap(&ui, "⌘K", "Commande K", Some("Meta+K")), auto);
    keycap(&ui, "⌘K ⌘↑", "Commande K, puis Commande Flèche haut", None);
    keycap(&ui, "Ctrl+L", "Contrôle L", Some("Control+L"));

    ui.tree.set_shortcut_platform(ShortcutPlatform::Linux);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(keycap(&ui, "Ctrl+K", "Contrôle K", Some("Control+K")), auto);

    ui.store.set_system_locale(Some("de"), Direction::Rtl);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        keycap(&ui, "Ctrl+K", "Steuerung K", Some("Control+K")),
        auto
    );
    keycap(&ui, "⌘J", "Befehlstaste J", Some("Meta+J"));
}

fn keycap(ui: &FretTester, caption: &str, spoken: &str, keys: Option<&str>) -> NodeId {
    let node = required_text(ui, caption);
    let semantics = ui.tree.semantic_node(node).unwrap();
    assert_eq!(semantics.label.as_deref(), Some(spoken));
    assert_eq!(
        semantics
            .properties
            .as_ref()
            .and_then(|props| props.keyshortcuts.as_deref()),
        keys,
    );
    assert_eq!(ui.tree.resolved_layout_direction(node), Direction::Ltr);
    node
}

# `@fret(1)` App, Studio, and Game HUD Recipes

All recipes below conform to the frozen `@fret(1)` specification (`docs/fret-language-spec.md`) and pair with a `fret.toml` manifest.

## 1. App Settings Card

```fret
@fret(1)

export tokens SettingsTokens as st {
    surface {
        card: Color = #252b36
        action: Color = #304f87
        action_hover: Color = #3a5a99
        action_pressed: Color = #243c69
    }
    text {
        primary: Color = #f1f4fb
    }
    focus {
        ring: Color = #93c5fd
    }
    space {
        sm: Length = 8dp
        md: Length = 16dp
    }
    radius {
        md: Length = 8dp
    }
    motion {
        hover: Duration = 90ms
    }
}

export theme evening for SettingsTokens {
    surface {
        card = #1d222c
    }
}

action save(preset: String, include_history: Bool) = "settings.save"

skin ActionButtonSkin {
    pad_x: 12dp
    pad_y: 8dp
    radius: $st.radius.md
    bg: $st.surface.action
    @transition(prop: .bg, duration: $st.motion.hover, curve: .ease_out)
    when .pressed {
        bg: $st.surface.action_pressed
        @transition(prop: .bg, duration: 0ms, curve: .linear)
    } else when .hover {
        bg: $st.surface.action_hover
    }
    when .focus_visible {
        outline: { width: 2px, offset: 2dp, color: $st.focus.ring }
    }
}

component HistoryToggle(inout checked: Bool = state(false)) wraps headless::Toggle {
    row(skin: ActionButtonSkin, value <=>? checked, a11y_label: "Toggle export history")
        @wire(headless::Toggle::Trigger) {
        text(checked ? "History included" : "History excluded", color: $st.text.primary)
    }
}

component SaveButton() wraps headless::Button {
    event activate()
    row(skin: ActionButtonSkin, a11y_label: "Save settings")
        @wire(headless::Button::Trigger)
        as export part trigger: Skin<Paint> {
        on press => emit self::activate()
        text("Save", color: $st.text.primary)
    }
}

export component SettingsScreen() {
    state include_history: Bool = false

    col(w: 320dp, pad: $st.space.md, gap: $st.space.sm, bg: $st.surface.card, radius: $st.radius.md)
        @theme(apply: evening, patch: { $st.radius.md: 6dp }) {
        HistoryToggle &toggle(checked <=> include_history)
        SaveButton &save_btn() {
            on activate => emit save(preset: "Desktop", include_history: include_history)
        }
    }
}
```

## 2. Studio Workbench (`split_scope` + `Secret<String>` Safe Field)

```fret
@fret(1)

export struct AxisEntry {
    id: RowKey
    label: String
    value: Number
}

const axes: List<AxisEntry> = [
    { id: 1u64, label: "X", value: 0.25 },
    { id: 2u64, label: "Y", value: 0.50 },
]

fn format_axis(value: Number) -> String {
    let percent = value * 100.0
    f"{percent:.2}%"
}

export component WorkbenchDemo() {
    TransformWorkbench(secret_token: "demo")
}

component TransformWorkbench(secret_token: Secret<String>) {
    state lead_ratio: Ratio = 0.35

    col(w: 480dp, h: 240dp, pad: 12dp, gap: 6dp, split_scope: { ratio: lead_ratio, min: 120dp, max: 240dp }) {
        row(w: 1fr, gap: 12dp, align_y: .center) {
            text("API Token", w: .split_lead, font_weight: 600)
            // Secret text must carry a proven extrinsic width and single-line truncation.
            text(secret_token, w: 180dp, truncate: true)
        }

        for entry in axes key entry.id {
            row(w: 1fr, gap: 12dp, align_y: .center) {
                text(entry.label, w: .split_lead)
                text(format_axis(entry.value), w: 1fr)
            }
        }
    }
}
```

## 3. 120 Hz Game HUD (`choreography` + `keyframes` + `rich_text`)

```fret
@fret(1)

export enum ChargeState { Charging, Ready }

tokens ChargeHudTokens as hud {
    surface: Color = #181d2b
    surface_hover: Color = #222a3e
    surface_pressed: Color = #101521
    focus: Color = #b0f1ec
    ink: Color = #ffffff
    accent: Color = #b0f1ec
    radius: Length = 6dp
    hover_duration: Duration = 90ms
}

action charge() = "hud.charge"

keyframes ready_pulse {
    from { opacity: 0.65 }
    to { opacity: 1.0 }
}

skin ChargeButtonSkin {
    pad_x: 12dp
    pad_y: 8dp
    radius: $hud.radius
    bg: $hud.surface
    @transition(prop: .bg, duration: $hud.hover_duration, curve: .ease_out)
    when .pressed {
        bg: $hud.surface_pressed
        @transition(prop: .bg, duration: 0ms, curve: .linear)
    } else when .hover {
        bg: $hud.surface_hover
    }
    when .focus_visible {
        outline: { width: 2px, offset: 2dp, color: $hud.focus }
    }
}

component ChargeButton() wraps headless::Button {
    event activate()
    row(skin: ChargeButtonSkin, a11y_label: "Charge shield")
        @wire(headless::Button::Trigger)
        as export part trigger: Skin<Paint, Motion> {
        on press => emit self::activate()
        rich_text(rich([span("Tap ", color: $hud.ink), span("to charge", color: $hud.accent)]))
    }
}

export component ChargeHud() {
    state charge_state: ChargeState = .Charging

    choreography pulse(charge_state) {
        from .Charging -> .Ready {
            &trigger {
                play ready_pulse duration: 180ms curve: .linear phase: .enter
            }
        }
    }

    grid(cols: [140dp, 1fr], gap: 12dp, pad: 12dp, bg: $hud.surface) {
        text(
            match charge_state {
                .Charging => "Charging",
                .Ready => "Ready",
            },
            color: $hud.accent,
        )

        ChargeButton &trigger() {
            on activate => {
                set charge_state = .Ready
                emit charge()
            }
        }
    }
}
```

## 4. Typed route stack

Mount `Pages` alone to preview Home. In a host-bound wrapper, declare
`extern readonly current: Navigation = "app.nav"` at module scope and render
`Pages(nav: current)`. Handle `nav.push` and `nav.back` in Rust. The entry key changes
on push while the shared motion key stays constant.

```fret
@fret(1)
export enum Route { Home, Profile(u64) }

export struct Navigation {
    entry: u64
    route: Route
    can_back: Bool
}

action push(Route) = "nav.push"

action back() = "nav.back"

tokens RouteTokens as rt {
    panel: Color = #142235
    ink: Color = #f5f9ff
    control: Color = #29558c
    focus: Color = #93c5fd
    flight: Duration = 160ms
}

skin LinkButton {
    pad: 12dp
    bg: $rt.control
    when .focus_visible { outline: { color: $rt.focus, width: 2px } }
}

export component Pages(nav: Navigation = { entry: 1u64, route: .Home, can_back: false }) {
    col(gap: 8dp, pad: 16dp, bg: $rt.panel, color: $rt.ink) {
        if nav.can_back {
            button(a11y_label: "Back", skin: LinkButton) {
                on click => emit back()
                text("Back", hit: .none)
            }
        }
        for page in [nav] key page.entry {
            match page.route {
                .Home => {
                    button(a11y_label: "Open profile", skin: LinkButton) {
                        on click => emit push(.Profile(42u64))
                        text("Open profile", hit: .none)
                            @flip(key: "profile", duration: $rt.flight)
                    }
                }
                .Profile(id) => {
                    text(f"Profile {id}", selectable: true)
                        @flip(key: "profile", duration: $rt.flight)
                }
            }
        }
    }
}
```

## Verify a Module or Package

```sh
# Frozen @fret(1) compile / format / .fretb verification (active today via fret-compiler):
cargo nextest run -p fret-compiler --test registries -E 'test(/^skill_examples::/)'
cargo nextest run --manifest-path kits/Cargo.toml -p fret-cli --test skill_sync

# Keep @flip off the choreography target. Use a HoldButton for hold-to-confirm.
fret fmt src/hud.fret --check
fret check src/hud.fret -D dead_press_on_primitive --deny-warnings
fret preview src/hud.fret --entry ChargeHud --check --backend cpu --size 640x320 --format json --out hud.png
```

//! Mounted App range controls shared by live interaction and GPU capture tests.

use std::time::Duration;

use fret_base::PartId;
use fret_core::{Direction, NodeId, UiTree};
use fret_data::{DataStore, runtime::MountedBundle};
use fret_datetime::{
    CalendarLocaleLabels, CalendarOptions, CalendarSelection, CalendarSelectionMode, CalendarState,
    Date, DateConstraint, DateFilter, DateFormatSpec, DatePickerState, DateRange,
    mount::{DateTimeMount, publish_calendar, publish_date_picker},
};
use fret_test::{
    FretTester,
    golden::{RgbaImage, contrast_ratio},
};

use crate::craft_harness::SceneBuilder;

const SCENE: &str = r#"@fret(1)
import { Calendar, CalendarView, DatePicker, DatePickerView } from "@fret_ui/app"
import { AppTokens, light, dark, high_contrast } from "@fret_ui/app/themes"

extern readonly standalone: CalendarView
extern readonly picker: DatePickerView
extern readonly calendar: CalendarView

export component Scene() {
    col(w: 100vw, h: 100vh, pad: 16dp, gap: 20dp, bg: $AppTokens.surface.base, color: $AppTokens.text.primary, text_style: $AppTokens.font.body) @theme(apply: THEME) {
        PICKER
        Calendar(view: standalone, visible: !picker.open)
    }
}
"#;

pub fn feb(day: i8) -> Date {
    Date::new(2024, 2, day).unwrap()
}

pub fn march(day: i8) -> Date {
    Date::new(2024, 3, day).unwrap()
}

pub struct DateRangeScene {
    pub ui: FretTester,
    pub date: DateTimeMount,
    pub popup: DateTimeMount,
    pub standalone: DateTimeMount,
    pub picker: DatePickerState,
    pub calendar: CalendarState,
    labels: CalendarLocaleLabels,
}

impl DateRangeScene {
    pub fn new(
        size: [u32; 2],
        theme: &str,
        direction: Direction,
        scale: f32,
        show_picker: bool,
    ) -> Self {
        let labels = CalendarLocaleLabels::default();
        let options = CalendarOptions::default().with(|opts| {
            opts.number_of_months = 2;
            opts.selection_mode = CalendarSelectionMode::Range;
            opts.today = Some(feb(29));
            opts.constraint = DateConstraint::default().with(|limits| {
                limits.filter = Some(DateFilter::Set([feb(28)].into()));
            });
        });
        let mut calendar = CalendarState::new(feb(26), options.clone());
        assert!(
            calendar.set_selection(CalendarSelection::Range(DateRange::new(feb(26), march(8))))
        );
        let mut popup = CalendarState::new(feb(26), options);
        popup.set_selection(CalendarSelection::Range(DateRange::new(feb(29), march(12))));
        let mut picker = DatePickerState::new(popup, DateFormatSpec::MDY);
        if show_picker {
            picker.open_calendar();
        }
        let source = SCENE.replace("THEME", theme).replace(
            "PICKER",
            "DatePicker(view: picker, calendar_view: calendar)",
        );
        let mut store = DataStore::new();
        publish(&mut store, &calendar, &picker, &labels);
        let mut ui = SceneBuilder::new(&source, size)
            .direction(direction)
            .font_scale(scale)
            .high_contrast(theme == "high_contrast")
            .store(store)
            .mount();
        let (date, popup, standalone) = ui
            .with_mount(|tree, _, _, mount| {
                let date = mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some("date_picker"))
                    .unwrap();
                let binding = DateTimeMount::bind(tree, mount, date).unwrap();
                let [popup, standalone] = calendars(tree, mount, part(&binding, "dialog"));
                (binding, popup, standalone)
            })
            .unwrap();
        let mut scene = Self {
            ui,
            date,
            popup,
            standalone,
            picker,
            calendar,
            labels,
        };
        scene.refresh();
        scene
    }

    pub fn refresh(&mut self) {
        let Self {
            ui,
            date,
            popup,
            standalone,
            picker,
            calendar,
            labels,
        } = self;
        publish(&mut ui.store, calendar, picker, labels);
        ui.with_mount(|tree, store, base, mounted| {
            base.flush_with_mount_deltas(tree, store, mounted, |tree, _, mount, delta| {
                date.sync(tree, mount, delta);
                popup.sync(tree, mount, delta);
                standalone.sync(tree, mount, delta);
            })
        })
        .unwrap()
        .unwrap();
        ui.pump(Duration::from_millis(16)).unwrap();
        ui.with_mount(|tree, store, _, mounted| {
            assert!(date.project_date_picker(tree, picker));
            assert!(popup.project_calendar(tree, store, mounted, picker.calendar(), labels));
            assert!(standalone.project_calendar(tree, store, mounted, calendar, labels));
        })
        .unwrap();
        ui.pump_until_settled().unwrap();
    }

    pub fn calendar_day(&mut self, date: Date, popup: bool) -> NodeId {
        let key = DateFormatSpec::ISO.format(date);
        let binding = if popup { &self.popup } else { &self.standalone };
        self.ui
            .with_mount(|_, store, _, mount| {
                binding
                    .parts()
                    .nodes(PartId("day"))
                    .find(|&node| {
                        mount
                            .active_prop(store, node, "item_key")
                            .is_some_and(|item| item.as_str() == Some(key.as_str()))
                    })
                    .unwrap()
            })
            .unwrap()
    }
}

fn assert_range_cap_pixels(
    scene: &mut DateRangeScene,
    image: &RgbaImage,
    theme: &str,
    popup: bool,
) {
    let (dates, today) = if popup {
        ([feb(29), march(12)], Some(feb(29)))
    } else {
        ([feb(26), march(8)], None)
    };
    let (primary, minimum) = match theme {
        "high_contrast" => ([255, 255, 255, 255], 7.0),
        "dark" => ([229, 229, 229, 255], 4.5),
        _ => ([23, 23, 23, 255], 4.5),
    };
    for date in dates {
        let day = scene.calendar_day(date, popup);
        let tree = &scene.ui.tree;
        let cap = tree.find_by_key(day, "calendar_cap").unwrap();
        let rect = tree.visual_bounds(cap).unwrap();
        let pixel = |x: f32, y: f32| image.pixel(x as u32, y as u32).unwrap();
        let fill = pixel(rect.x + rect.width / 2.0, rect.y + 5.0);
        assert!(
            fill.into_iter()
                .zip(primary)
                .all(|(actual, expected)| actual.abs_diff(expected) <= 1),
            "{theme} {date} cap fill {fill:?}, expected {primary:?}",
        );

        let label = tree
            .children(day)
            .iter()
            .copied()
            .find(|&node| tree.text_content(node).is_some())
            .unwrap();
        let text = tree.visual_bounds(label).unwrap();
        // Sample the centered glyphs clear of the cap corners, focus ring and today mark.
        let xs = (text.x.max(rect.x + 4.0).ceil() as u32)
            ..((text.x + text.width).min(rect.x + rect.width - 4.0).floor() as u32);
        let ys = ((rect.y + rect.height * 0.23).ceil() as u32)
            ..((rect.y + rect.height * 0.77).floor() as u32);
        let contrast = ys
            .flat_map(|y| xs.clone().map(move |x| (x, y)))
            .map(|(x, y)| contrast_ratio(fill, image.pixel(x, y).unwrap()))
            .fold(1.0, f32::max);
        assert!(
            contrast >= minimum,
            "{theme} {date} label contrast {contrast:.2}:1"
        );
        eprintln!("{theme} {date} cap label {contrast:.2}:1");
        if today == Some(date) {
            let mark = tree.find_by_key(day, "today_mark").unwrap();
            let mark = tree.visual_bounds(mark).unwrap();
            let dot = pixel(mark.x + mark.width / 2.0, mark.y + mark.height / 2.0);
            let contrast = contrast_ratio(fill, dot);
            assert!(
                contrast >= minimum,
                "{theme} {date} today mark contrast {contrast:.2}:1"
            );
            eprintln!("{theme} {date} today mark {contrast:.2}:1");
        }
    }
}

cpu_only! {
    #[test]
    fn app_calendar_range_caps_and_today_mark_contrast_in_all_themes() {
        use fret_test::golden::CpuGoldenRenderer;

        let mut renderer = CpuGoldenRenderer::default();
        for theme in ["light", "dark", "high_contrast"] {
            for popup in [false, true] {
                let mut scene = DateRangeScene::new([800, 730], theme, Direction::Ltr, 1.0, popup);
                let capture = renderer.capture(&scene.ui).unwrap();
                assert_range_cap_pixels(&mut scene, capture.image(), theme, popup);
            }
        }
    }
}

pub fn part(binding: &DateTimeMount, name: &'static str) -> NodeId {
    binding.parts().part(PartId(name)).unwrap()
}

fn publish(
    store: &mut DataStore,
    calendar: &CalendarState,
    picker: &DatePickerState,
    labels: &CalendarLocaleLabels,
) {
    let standalone = store.path("standalone");
    let picker_path = store.path("picker");
    let popup = store.path("calendar");
    publish_calendar(store, standalone, calendar, labels);
    publish_date_picker(store, picker_path, picker);
    publish_calendar(store, popup, picker.calendar(), labels);
}

fn calendars(tree: &mut UiTree, mount: &MountedBundle, dialog: NodeId) -> [DateTimeMount; 2] {
    let mut popup = None;
    let mut standalone = None;
    for root in mount
        .live_nodes()
        .filter(|&node| mount.tag(node) == Some("calendar"))
    {
        let is_popup =
            std::iter::successors(Some(root), |&node| tree.parent(node)).any(|node| node == dialog);
        let slot = if is_popup {
            &mut popup
        } else {
            &mut standalone
        };
        *slot = DateTimeMount::bind(tree, mount, root);
    }
    [popup.unwrap(), standalone.unwrap()]
}

#[cfg(feature = "registry-goldens")]
gpu_only! {
    #[test]
    fn app_calendar_range_and_date_picker_gpu_matrix() {
        use crate::{capture_gpu, craft_harness::save_fixture_capture};

        for (name, theme, direction, scale, size) in [
            ("light", "light", Direction::Ltr, 1.0, [800, 730]),
            ("dark", "dark", Direction::Ltr, 1.0, [800, 730]),
            ("high-contrast", "high_contrast", Direction::Ltr, 1.0, [800, 730]),
            ("rtl", "light", Direction::Rtl, 1.0, [800, 730]),
            ("text-2x", "light", Direction::Ltr, 2.0, [1200, 1100]),
        ] {
            // Capture the standalone grid and the open picker separately. The picker
            // opens over the app surface, just as it does in an application.
            let mut scene = DateRangeScene::new(size, theme, direction, scale, false);
            let capture = capture_gpu(&scene.ui, size).unwrap();
            eprintln!("{name}: {} ({:?}, {:?})", capture.adapter.name, capture.adapter.backend, capture.adapter.device_type);
            assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
            assert_range_cap_pixels(&mut scene, &capture.image, theme, false);
            if theme == "high_contrast" {
                let samples = [26, 27, 28].map(|day| {
                    let node = scene.calendar_day(feb(day), false);
                    let rect = scene.ui.tree.visual_bounds(node).unwrap();
                    capture.image.pixel(rect.x as u32 + 10, rect.y as u32 + 7).unwrap()
                });
                let [cap, band, disabled] = samples;
                assert!(contrast_ratio(cap, band) >= 3.0, "{cap:?} {band:?}");
                assert!(contrast_ratio(band, disabled) >= 3.0, "{band:?} {disabled:?}");
            }
            save_fixture_capture(&capture.image, &format!("calendar-{name}.png"));

            let trigger = part(&scene.date, "trigger");
            assert!(scene.ui.tree.set_focus_in(scene.ui.root(), trigger));
            scene.picker.open_calendar();
            scene.refresh();
            let capture = capture_gpu(&scene.ui, size).unwrap();
            assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
            assert_range_cap_pixels(&mut scene, &capture.image, theme, true);
            save_fixture_capture(&capture.image, &format!("date-picker-{name}.png"));
        }
    }
}

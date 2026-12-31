use super::{Point, emit::clipped_fill, stroke::StrokeUnion};
use fret_render::{ClipPolygon, Color, DrawList, Icon, IconMaskIdentity};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(super) struct StrokeScratch {
    pub(super) points: Vec<Point>,
    pub(super) polyline: PolylineScratch,
    pub(super) paths: PathCache,
    pub(super) polygon: PolygonScratch,
}

#[derive(Debug, Default)]
pub(super) struct PolygonScratch {
    pub(super) outline: Vec<Point>,
    pub(super) triangles: Vec<[Point; 3]>,
}

#[derive(Debug, Default)]
pub(super) struct PolylineScratch {
    pub(super) run: Vec<Point>,
    pub(super) union: StrokeUnion,
}

#[derive(Debug, Default)]
pub(super) struct PathCache {
    pub(super) tolerance: f64,
    entries: Vec<PathCacheEntry>,
    geometry_bytes: usize,
    uncached_masks: BTreeMap<usize, IconMaskIdentity>,
}

const PATH_CACHE_ENTRIES: usize = 2048;
const PATH_CACHE_BYTES: usize = 4 * 1024 * 1024;
const PATH_CACHE_RETAINED_SLOTS: usize = 128;

#[derive(Debug)]
enum PathCacheEntry {
    Uncached,
    Cached(Option<PathGeometry>),
}

#[derive(Debug)]
pub(super) enum PathGeometry {
    Clip(ClipPolygon),
    Mask(Icon),
}

impl PathGeometry {
    fn emit(&self, out: &mut DrawList, color: Color) {
        match self {
            Self::Clip(clip) => clipped_fill(out, clip.clone(), color),
            Self::Mask(icon) => out.push_icon(icon, icon.view_box(), color),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Clip(_) => 0,
            Self::Mask(icon) => icon.estimated_heap_bytes(),
        }
    }
}

impl PathCache {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to(PATH_CACHE_RETAINED_SLOTS);
        self.geometry_bytes = 0;
        self.uncached_masks.clear();
    }

    pub(super) fn emit(
        &mut self,
        next: &mut usize,
        out: &mut DrawList,
        color: Color,
        build: impl FnOnce(Option<IconMaskIdentity>) -> Option<PathGeometry>,
    ) {
        // At a fixed tolerance, existing commands visit the same slots even after a push.
        let index = *next;
        *next += 1;
        if let Some(PathCacheEntry::Cached(geometry)) = self.entries.get(index) {
            if let Some(geometry) = geometry {
                geometry.emit(out, color);
            }
            return;
        }
        let geometry = build(self.uncached_masks.get(&index).copied());
        let bytes = self
            .geometry_bytes
            .saturating_add(geometry.as_ref().map_or(0, PathGeometry::heap_bytes));
        // Reserve the bounded slot array in the estimate, allowing later cheap slots to
        // enter the cache even when an earlier expensive path bypasses it.
        let cache_payload = index < PATH_CACHE_ENTRIES
            && bytes <= PATH_CACHE_BYTES - PATH_CACHE_ENTRIES * size_of::<PathCacheEntry>();
        if !cache_payload && let Some(PathGeometry::Mask(icon)) = &geometry {
            self.uncached_masks.insert(index, icon.mask_identity());
        }
        if let Some(geometry) = &geometry {
            geometry.emit(out, color);
        }
        if index < PATH_CACHE_ENTRIES {
            if index == self.entries.len() {
                self.entries.push(PathCacheEntry::Uncached);
            }
            if cache_payload {
                self.geometry_bytes = bytes;
                self.entries[index] = PathCacheEntry::Cached(geometry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CanvasCmd, Painter2D};
    use fret_render::{DrawCmd, IconId, IconPath, IconStyle};

    fn icon_ids(list: &DrawList) -> Vec<IconId> {
        list.icons().iter().map(Icon::id).collect()
    }

    #[test]
    fn path_cache_limits_entries_and_bytes_and_releases_peak_slots() {
        let mut cache = PathCache::default();
        let mut list = DrawList::new();
        let mut next = 0;
        let too_large = "M0 0H1V1H0Z ".repeat(PATH_CACHE_BYTES / 12 + 1);
        cache.emit(&mut next, &mut list, Color::WHITE, |_| {
            Some(PathGeometry::Mask(Icon::new([IconPath::new(
                too_large,
                IconStyle::Fill,
            )])))
        });
        assert!(matches!(cache.entries[0], PathCacheEntry::Uncached));
        assert_eq!(list.icons().len(), 1);
        let icon = Icon::new([IconPath::new("M0 0H1V1H0Z", IconStyle::Fill)]);
        cache.emit(&mut next, &mut list, Color::WHITE, |_| {
            Some(PathGeometry::Mask(icon.clone()))
        });
        while next <= PATH_CACHE_ENTRIES {
            cache.emit(&mut next, &mut list, Color::WHITE, |_| None);
        }
        assert_eq!(cache.entries.len(), PATH_CACHE_ENTRIES);
        assert_eq!(cache.geometry_bytes, icon.estimated_heap_bytes());
        next = 1;
        list.clear();
        cache.emit(&mut next, &mut list, Color::BLACK, |_| {
            panic!("rebuild of cached path")
        });
        assert_eq!(icon_ids(&list), [icon.id()]);
        cache.clear();
        assert_eq!(cache.geometry_bytes, 0);
        assert!(cache.entries.capacity() <= PATH_CACHE_RETAINED_SLOTS);
    }

    #[test]
    fn painter_reuses_mask_ids_beyond_the_payload_cache() {
        let mut painter = Painter2D::new();
        for index in 0..2101 {
            let x = index as f32 * 8.0;
            painter.push(CanvasCmd::Polyline {
                points: vec![[x, 0.0], [x + 4.0, 0.0], [x + 4.0, 4.0]],
                stroke_width: 1.0,
                color: Color::WHITE,
                closed: false,
            });
        }
        let mut list = DrawList::new();
        painter.emit_draw_list(&mut list, 0.25);
        let expected = icon_ids(&list);
        assert_eq!(expected.len(), 2101);
        assert!(expected.windows(2).all(|pair| pair[0] != pair[1]));
        for _ in 0..2 {
            list.clear();
            painter.emit_draw_list(&mut list, 0.25);
            assert_eq!(icon_ids(&list), expected);
        }
        let scratch = painter.stroke.lock().unwrap();
        assert_eq!(scratch.paths.entries.len(), PATH_CACHE_ENTRIES);
        assert_eq!(
            scratch.paths.uncached_masks.len(),
            2101 - PATH_CACHE_ENTRIES
        );
    }

    #[test]
    fn painter_reuses_static_path_mask_ids_and_keeps_draw_tints() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Painter2D>();

        let mut builder = crate::PathBuilder::new();
        builder
            .move_to([0.0, 0.0])
            .cubic_to([0.0, 20.0], [20.0, 20.0], [20.0, 0.0]);
        let path = CanvasCmd::Path {
            path: builder.build(),
            stroke_width: 2.0,
            color: Color::WHITE,
        };
        let polygon = CanvasCmd::Polygon {
            points: vec![
                [0.0, 0.0],
                [8.0, 0.0],
                [8.0, 4.0],
                [4.0, 4.0],
                [4.0, 8.0],
                [0.0, 8.0],
            ],
            fill_color: Color::BLACK,
            stroke: None,
        };
        let mut painter = Painter2D::new();
        painter.push(path.clone());
        painter.push(polygon.clone());
        let mut list = DrawList::new();
        painter.emit_draw_list(&mut list, 0.25);
        let expected = icon_ids(&list);
        assert_eq!(expected.len(), 2);
        assert!(
            matches!(list.commands(), [DrawCmd::GlyphRun { color: first, .. }, DrawCmd::GlyphRun { color: second, .. }]
            if *first == Color::WHITE && *second == Color::BLACK)
        );
        for tolerance in [0.25, f32::NAN] {
            list.clear();
            painter.emit_draw_list(&mut list, tolerance);
            assert_eq!(icon_ids(&list), expected);
        }

        painter.push(polygon);
        list.clear();
        painter.emit_draw_list(&mut list, 0.25);
        assert_eq!(&icon_ids(&list)[..2], expected.as_slice());
        assert_eq!(list.icons().len(), 3);

        list.clear();
        painter.emit_draw_list(&mut list, 2.0);
        let coarse = icon_ids(&list);
        assert_ne!(coarse[0], expected[0]);
        list.clear();
        painter.emit_draw_list(&mut list, 2.0);
        assert_eq!(icon_ids(&list), coarse);

        painter.clear();
        painter.push(path);
        list.clear();
        painter.emit_draw_list(&mut list, 2.0);
        assert_eq!(list.icons().len(), 1);
        assert_ne!(list.icons()[0].id(), coarse[0]);
    }
}

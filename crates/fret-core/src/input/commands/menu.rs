use std::collections::BTreeMap;

use smol_str::SmolStr;

use super::{
    CommandAvailability, CommandContext, CommandProjection, CommandRegistry, InvocationArgs,
};
use crate::input::keymap::{ShortcutScratch, ShortcutSource};
use crate::{ActionId, KeyChord, Keymap, NodeId, ShortcutPlatform, UiTree};

/// Stable name of a reusable menu surface, independent of its presentation label.
pub type MenuSurfaceId = SmolStr;

/// Intended presentation of a registered menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSurfaceKind {
    /// Top-level application menu.
    MenuBar,
    /// Menu opened on an explicit target.
    ContextMenu,
    /// Nested surface shared by one or more parents.
    Submenu,
}

/// Content of one placement. Submenu labels belong to the parent link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntryKind {
    /// Invoke the registered command with its resolved arguments.
    Command(ActionId),
    /// Link to a named surface.
    Submenu {
        /// Target surface.
        id: MenuSurfaceId,
        /// Display text in the parent.
        label: SmolStr,
        /// Optional icon registry key.
        icon: Option<SmolStr>,
    },
}

/// One ordered entry in a named group of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuPlacement {
    surface: MenuSurfaceId,
    group: SmolStr,
    order: i32,
    entry: MenuEntryKind,
}

impl MenuPlacement {
    /// Places an entry at the given priority. Smaller orders appear first.
    pub fn new(
        surface: impl Into<MenuSurfaceId>,
        group: impl Into<SmolStr>,
        order: i32,
        entry: MenuEntryKind,
    ) -> Self {
        Self {
            surface: surface.into(),
            group: group.into(),
            order,
            entry,
        }
    }
    /// Destination menu.
    pub fn surface(&self) -> &str {
        &self.surface
    }
    /// Destination group.
    pub fn group(&self) -> &str {
        &self.group
    }
    /// Sort order within the group.
    pub fn order(&self) -> i32 {
        self.order
    }
    /// Command or nested menu link.
    pub fn entry(&self) -> &MenuEntryKind {
        &self.entry
    }
}

/// Projected command and its platform-specific keycaps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuNode {
    command: CommandProjection,
    keycaps: Vec<SmolStr>,
}

impl MenuNode {
    /// Action identity, label, icon, availability and checked state for this invocation.
    pub fn command(&self) -> &CommandProjection {
        &self.command
    }
    /// Winning binding or controller hint. Disabled items can display their blocked stroke.
    pub fn shortcut(&self) -> Option<&str> {
        self.command.declared_shortcut()
    }
    /// Display keycaps in stroke order. An opaque hint occupies a single cap.
    pub fn keycaps(&self) -> &[SmolStr] {
        &self.keycaps
    }

    fn new(
        mut command: CommandProjection,
        chord: Option<&KeyChord>,
        platform: ShortcutPlatform,
    ) -> Self {
        let keycaps = if let Some(chord) = chord {
            command.shortcut = chord.label(platform);
            command.usable = command.availability == CommandAvailability::Enabled;
            chord.keycaps(platform)
        } else if let Some(hint) = &mut command.hint {
            if let Some(chord) = KeyChord::from_hint(hint) {
                *hint = chord.label(platform).into();
                chord.keycaps(platform)
            } else {
                vec![hint.clone()]
            }
        } else {
            Vec::new()
        };
        Self { command, keycaps }
    }
}

/// A visible item in a menu snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectedMenuItem {
    /// Visible command, possibly disabled.
    Command(MenuNode),
    /// Nonempty child menu with its parent-facing presentation.
    Submenu {
        /// Parent-facing label.
        label: SmolStr,
        /// Optional icon registry key.
        icon: Option<SmolStr>,
        /// Projected child surface.
        menu: ProjectedMenu,
    },
    /// Boundary between two visible groups.
    Separator,
}

/// Owned snapshot for a host menu. Recheck eligibility when executing a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedMenu {
    id: MenuSurfaceId,
    kind: Option<MenuSurfaceKind>,
    items: Vec<ProjectedMenuItem>,
}

impl ProjectedMenu {
    /// Requested surface identity.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Registered presentation kind, absent for an unknown surface.
    pub fn kind(&self) -> Option<MenuSurfaceKind> {
        self.kind
    }
    /// Visible items in presentation order.
    pub fn items(&self) -> &[ProjectedMenuItem] {
        &self.items
    }
}

#[derive(Debug)]
struct Group {
    id: SmolStr,
    order: i32,
    entries: Vec<MenuPlacement>,
}

#[derive(Debug, Default)]
struct Surface {
    kind: Option<MenuSurfaceKind>,
    groups: Vec<Group>,
}

impl Surface {
    fn group(&mut self, id: SmolStr) -> &mut Group {
        let index = self
            .groups
            .iter()
            .position(|group| group.id == id)
            .unwrap_or_else(|| {
                self.groups.push(Group {
                    id,
                    order: 0,
                    entries: Vec::new(),
                });
                self.groups.len() - 1
            });
        &mut self.groups[index]
    }
}

/// Reusable menu topology. Groups and entries with equal order retain registration order.
#[derive(Debug, Default)]
pub struct MenuRegistry {
    surfaces: BTreeMap<MenuSurfaceId, Surface>,
}

struct MenuRoute<'a> {
    commands: &'a CommandRegistry,
    tree: &'a UiTree,
    context: &'a CommandContext,
    overlay: Option<NodeId>,
    platform: ShortcutPlatform,
}

impl MenuRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares a surface or changes its kind while retaining all placements.
    pub fn register_surface(&mut self, id: impl Into<MenuSurfaceId>, kind: MenuSurfaceKind) {
        self.surfaces.entry(id.into()).or_default().kind = Some(kind);
    }

    /// Sets the group's sort order. Implicit groups default to order zero.
    pub fn register_group(
        &mut self,
        surface: impl Into<MenuSurfaceId>,
        group: impl Into<SmolStr>,
        order: i32,
    ) {
        self.surfaces
            .entry(surface.into())
            .or_default()
            .group(group.into())
            .order = order;
    }

    /// Adds a placement. Surfaces can be declared before or after their placements.
    pub fn place(&mut self, placement: MenuPlacement) {
        let group = self
            .surfaces
            .entry(placement.surface.clone())
            .or_default()
            .group(placement.group.clone());
        let index = group
            .entries
            .partition_point(|entry| entry.order <= placement.order);
        group.entries.insert(index, placement);
    }

    /// Resolves a menu against a captured command route. Pass no keymap for hints alone.
    /// Unknown surfaces, missing commands, cycles and empty submenus contribute no items.
    pub fn project(
        &self,
        commands: &CommandRegistry,
        tree: &UiTree,
        context: &CommandContext,
        surface: &str,
        keymap: Option<&Keymap>,
        platform: ShortcutPlatform,
    ) -> ProjectedMenu {
        let route = MenuRoute {
            commands,
            tree,
            context,
            overlay: None,
            platform,
        };
        self.resolve(surface, route, keymap, |_| None)
    }

    /// Uses a host's already evaluated binding for each action, falling back to descriptor hints.
    pub fn project_with_shortcuts<'a>(
        &self,
        commands: &CommandRegistry,
        tree: &UiTree,
        context: &CommandContext,
        surface: &str,
        platform: ShortcutPlatform,
        shortcut: impl Fn(ActionId) -> Option<&'a KeyChord>,
    ) -> ProjectedMenu {
        let route = MenuRoute {
            commands,
            tree,
            context,
            overlay: None,
            platform,
        };
        self.resolve(surface, route, None, shortcut)
    }

    /// Projects a selection that will close an overlay using the tree's own bindings and platform.
    pub fn project_overlay(
        &self,
        tree: &UiTree,
        overlay: NodeId,
        context: &CommandContext,
        surface: &str,
    ) -> ProjectedMenu {
        let route = MenuRoute {
            commands: tree.commands(),
            tree,
            context,
            overlay: Some(overlay),
            platform: tree.shortcut_platform(),
        };
        self.resolve(surface, route, Some(tree.keymap()), |_| None)
    }

    fn resolve<'a>(
        &self,
        surface: &str,
        route: MenuRoute<'_>,
        keymap: Option<&Keymap>,
        shortcut: impl Fn(ActionId) -> Option<&'a KeyChord>,
    ) -> ProjectedMenu {
        let MenuRoute {
            commands,
            tree,
            context,
            overlay,
            platform,
        } = route;
        let status = tree.projection_context(overlay, context).and_then(|()| {
            if !std::ptr::eq(commands, tree.commands())
                && let Some(validate) = &commands.context_validator
            {
                validate(tree, context).map_err(Some)?;
            }
            Ok(())
        });
        let mut rows = BTreeMap::new();
        let project = |descriptor| tree.project_descriptor(descriptor, context, None, &status);
        let mut winners = BTreeMap::new();
        if status.is_ok()
            && let Some(map) = keymap
        {
            let source = ShortcutSource {
                commands,
                map,
                platform,
                show_disabled: true,
            };
            let mut scratch = ShortcutScratch::default();
            let mut evaluate = |binding: &crate::KeyBinding| {
                let Some(descriptor) = commands.get(binding.action) else {
                    return (tree.binding_invocation(binding, context).0, false);
                };
                let (row, args) = rows
                    .entry(binding.action.0)
                    .or_insert_with(|| project(descriptor));
                if binding.args.is_none() || binding.args.as_ref() == args.as_ref() {
                    return (row.availability.clone(), true);
                }
                let invocation = InvocationArgs::Explicit(binding.args.as_ref());
                (
                    tree.evaluate_validated(descriptor, context, invocation).0,
                    false,
                )
            };
            for (action, chord) in
                tree.shortcut_winners(source, context, &mut scratch, &mut evaluate)
            {
                winners.entry(action.0).or_insert(chord);
            }
        }
        self.project_surface(surface, &mut Vec::new(), &mut |action| {
            let descriptor = commands.get(action)?;
            let (row, _) = rows.entry(action.0).or_insert_with(|| project(descriptor));
            if row.availability == CommandAvailability::Hidden {
                return None;
            }
            let chord = match row.availability {
                CommandAvailability::Enabled => {
                    winners.get(&action.0).copied().or_else(|| shortcut(action))
                }
                _ if row.hint.is_none() => winners.get(&action.0).copied(),
                _ => None,
            };
            Some(MenuNode::new(row.clone(), chord, platform))
        })
    }

    fn project_surface<'a>(
        &'a self,
        id: &'a str,
        path: &mut Vec<&'a str>,
        command: &mut impl FnMut(ActionId) -> Option<MenuNode>,
    ) -> ProjectedMenu {
        let surface = self.surfaces.get(id);
        let mut result = ProjectedMenu {
            id: id.into(),
            kind: surface.and_then(|surface| surface.kind),
            items: Vec::new(),
        };
        let Some(surface) = surface else {
            return result;
        };
        if path.contains(&id) {
            return result;
        }
        path.push(id);
        let mut groups: Vec<_> = surface.groups.iter().collect();
        groups.sort_by_key(|group| group.order);
        for group in groups {
            let mut separate = !result.items.is_empty();
            for placement in &group.entries {
                let item = match placement.entry() {
                    MenuEntryKind::Command(action) => {
                        let Some(node) = command(*action) else {
                            continue;
                        };
                        ProjectedMenuItem::Command(node)
                    }
                    MenuEntryKind::Submenu { id, label, icon } => {
                        let menu = self.project_surface(id, path, command);
                        if menu.items.is_empty() {
                            continue;
                        }
                        ProjectedMenuItem::Submenu {
                            label: label.clone(),
                            icon: icon.clone(),
                            menu,
                        }
                    }
                };
                if separate {
                    result.items.push(ProjectedMenuItem::Separator);
                    separate = false;
                }
                result.items.push(item);
            }
        }
        path.pop();
        result
    }
}

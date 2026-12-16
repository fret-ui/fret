use super::{
    CONSOLE, Camera, ClipboardService, HistoryDirection, HostCommand, HostedSurface, PREVIEW,
    Result, RowKey, UiAction, UiValue, Workspace, lists, set_label,
};

fn context_row(workspace: &Workspace, ui: &HostedSurface, action: &UiAction) -> Option<RowKey> {
    let UiAction::Trigger {
        command_context: Some(context),
        ..
    } = action
    else {
        return None;
    };
    std::iter::successors(Some(context.target()), |&node| ui.tree.parent(node))
        .find_map(|node| workspace.hierarchy.view().row_typed_key(node).cloned())
}

pub(super) fn rename(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    action: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    if let UiAction::Trigger { payload, .. } = &action
        && let Some(key) = payload
            .as_ref()
            .and_then(RowKey::from_value)
            .or_else(|| context_row(workspace, ui, &action))
    {
        if !lists::object_index(&key).is_some_and(|id| workspace.document.can_rename(id)) {
            lists::unavailable(ui);
        } else if workspace.studio.context_menu_mounted(&ui.tree) {
            workspace.pending_rename = Some(key);
        } else {
            workspace
                .hierarchy
                .start_rename(ui, &key, &workspace.document);
        }
    }
    Ok(())
}

pub(super) fn delete(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    action: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    if let UiAction::Trigger { payload, .. } = &action
        && let Some(keys) = payload.as_ref().and_then(UiValue::as_list)
    {
        workspace.delete(ui, keys)?;
    } else if let Some(key) = context_row(workspace, ui, &action) {
        workspace.delete(ui, &[key.to_value()])?;
    }
    Ok(())
}

pub(super) fn create(
    workspace: &mut Workspace,
    _: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    let index = workspace.document.targets.roots.len();
    workspace.document.create(None, index, "New object")?;
    workspace.scene_dirty = true;
    Ok(())
}

pub(super) fn history(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    action: UiAction,
    _: &mut ClipboardService,
    commands: &mut Vec<HostCommand>,
) -> Result<()> {
    let Some(direction) = HistoryDirection::from_action(&ui.store, &action) else {
        return Ok(());
    };
    let id = workspace.studio.commands.context().document;
    if id == workspace.document.targets.document {
        if workspace.replay(ui, direction)? {
            commands.push(HostCommand::Redraw(PREVIEW));
        }
    } else if let Some(doc) = workspace.document.get_mut(id)
        && doc.replay(direction)?
    {
        commands.extend(
            workspace
                .panels
                .instances
                .keys()
                .copied()
                .map(HostCommand::Redraw),
        );
    }
    Ok(())
}

pub(super) fn toggle_visibility(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    commands: &mut Vec<HostCommand>,
) -> Result<()> {
    let id = workspace.studio.commands.context().document;
    if let Some(doc) = workspace.document.get_mut(id)
        && let Some(&target) = doc.targets.roots.first()
        && doc.toggle_visibility(target)?
    {
        workspace.sync_document(ui)?;
        commands.extend(
            workspace
                .panels
                .instances
                .keys()
                .copied()
                .map(HostCommand::Redraw),
        );
    }
    Ok(())
}

pub(super) fn mark_saved(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    let id = workspace.studio.commands.context().document;
    if let Some(doc) = workspace.document.get_mut(id)
        && let Some(ticket) = doc.history.begin_save()
    {
        doc.history.finish_save(ticket, true);
        set_label(&mut ui.store, "editor.status", "Save point set");
    }
    Ok(())
}

pub(super) fn inspect(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    workspace.diagnostics.toggle(
        ui,
        &mut [
            &mut workspace.mount,
            &mut workspace.hierarchy.mount,
            workspace.inspector.skin_mount(),
        ],
    )?;
    Ok(())
}

pub(super) fn copy(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    action: UiAction,
    clipboard: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    workspace.studio.handle_action(ui, &action, clipboard)?;
    Ok(())
}

pub(super) fn help(
    _: &mut Workspace,
    ui: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    set_label(
        &mut ui.store,
        "editor.status",
        "F2 Rename  |  Shift+F10 Context menu  |  Drag assets to the Inspector",
    );
    Ok(())
}

pub(super) fn reset_camera(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    workspace.camera = Camera::default();
    workspace.camera.snap = workspace.snap(ui);
    workspace.scene_dirty = true;
    Ok(())
}

pub(super) fn toggle_snap(
    workspace: &mut Workspace,
    ui: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    _: &mut Vec<HostCommand>,
) -> Result<()> {
    let value = !workspace.snap(ui);
    let _ = workspace.mount.set_local(
        &mut ui.store,
        workspace.mount.root_instance(),
        "editor_snap",
        value.into(),
    );
    workspace.update_snap(ui);
    Ok(())
}

pub(super) fn show_console(
    _: &mut Workspace,
    _: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    commands: &mut Vec<HostCommand>,
) -> Result<()> {
    commands.push(HostCommand::Show(CONSOLE));
    Ok(())
}

pub(super) fn show_preview(
    _: &mut Workspace,
    _: &mut HostedSurface,
    _: UiAction,
    _: &mut ClipboardService,
    commands: &mut Vec<HostCommand>,
) -> Result<()> {
    commands.extend([HostCommand::Show(PREVIEW), HostCommand::FloatPane(PREVIEW)]);
    Ok(())
}

// SPDX-License-Identifier: GPL-3.0-or-later

//! Cue templates (CUE-10): `SetCueTemplate` replaces or resets one type's template,
//! `SetCueTemplateProperty` edits one property of it. A template is judged as a cue of its type
//! is (the same ranges, limits and clamps), so an edit of it is refused where the same edit of a
//! real cue is. It is never in the cue tree, so a cue made from it is added as any new cue is.

use uuid::Uuid;

use crate::cue::{CUE_TYPES, Cue, CueKind};
use crate::model::{CueList, CueListId, Workspace};
use crate::validate::subtree_issues;

use super::properties::set_property;
use super::{Command, CommandError, CueProperty, Inverse, no_change, refuse};

/// Why `cue` cannot be the template of `kind`, if it cannot. Levels are not looked at here.
pub(crate) fn template_problem(kind: &str, cue: &Cue) -> Option<&'static str> {
    if !CUE_TYPES.contains(&kind) {
        return Some("that is not a cue type");
    }
    if cue.kind.type_name() != kind {
        return Some("a template is a cue of its own type");
    }
    if matches!(&cue.kind, CueKind::Group { children, .. } if !children.is_empty()) {
        return Some("a Group template holds no cues");
    }
    if cue.number.is_some() {
        return Some("a template has no cue number");
    }
    if cue.triggers.hotkey.is_some() || cue.triggers.hotkey_enabled {
        return Some("a template has no hotkey");
    }
    if cue.kind.media().is_some_and(|m| !file_allowed(m.as_str())) {
        return Some("a template's file is an absolute path");
    }
    None
}

/// Whether a template may hold `media`: no file yet, or an absolute path. A relative one would
/// name another file once the show is saved in another folder, which a template is not rebased for.
pub(crate) fn file_allowed(media: &str) -> bool {
    media.is_empty() || crate::media_path::is_absolute(media)
}

/// `SetCueTemplate`: the template of `kind` becomes `template`, or the built-in default (`None`).
pub(super) fn set_template(
    ws: &mut Workspace,
    kind: &str,
    template: Option<Cue>,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let mut template = template;
    if !restoring {
        if !CUE_TYPES.contains(&kind) {
            return Err(CommandError::InvalidValue("that is not a cue type"));
        }
        if let Some(cue) = &mut template {
            if let Some(reason) = template_problem(kind, cue) {
                return Err(CommandError::InvalidValue(reason));
            }
            ws.clamp_kind(&mut cue.kind);
            refuse(subtree_issues(ws, std::slice::from_ref(cue), 1))?;
        }
    }
    let old = ws.settings.cue_templates.get(kind).cloned();
    if old == template {
        return Ok(no_change());
    }
    match template {
        Some(cue) => ws.settings.cue_templates.insert(kind.to_owned(), cue),
        None => ws.settings.cue_templates.remove(kind),
    };
    Ok(Command::SetCueTemplate {
        kind: kind.to_owned(),
        template: old.map(Box::new),
    })
}

/// `SetCueTemplateProperty`: one property of the template of `kind`, judged as `SetCueProperty`
/// judges it on a cue. The template has to be set already.
pub(super) fn set_template_property(
    ws: &mut Workspace,
    kind: &str,
    property: CueProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let current = ws
        .settings
        .cue_templates
        .get(kind)
        .ok_or(CommandError::InvalidValue("that cue type has no template"))?;
    if !restoring
        && let CueProperty::Triggers { value } = &property
        && (value.hotkey.is_some() || value.hotkey_enabled)
    {
        return Err(CommandError::InvalidValue("a template has no hotkey"));
    }
    let id = current.id;
    let mut shadow = shadow(ws, current.clone());
    let inverse = set_property(&mut shadow, id, property, restoring).map_err(|e| match e {
        // A template is a cue of its own type: it may not become another one's.
        CommandError::KindChangeInvolvesGroup(_) => {
            CommandError::InvalidValue("a template is a cue of its own type")
        }
        other => other,
    })?;
    if is_empty(&inverse) {
        return Ok(no_change());
    }
    let new = shadow
        .cue_lists
        .first()
        .and_then(|list| list.cues.first())
        .cloned()
        .ok_or(CommandError::Internal)?;
    if !restoring && let Some(reason) = template_problem(kind, &new) {
        return Err(CommandError::InvalidValue(reason));
    }
    let old = ws.settings.cue_templates.insert(kind.to_owned(), new);
    Ok(Command::SetCueTemplate {
        kind: kind.to_owned(),
        template: old.map(Box::new),
    })
}

/// A workspace that holds only `cue` and what the checks of a cue's edit read (the patches and
/// the limits): an edit of something kept as a cue is goes through the one that edits a cue, so the
/// two cannot disagree.
pub(super) fn shadow(ws: &Workspace, cue: Cue) -> Workspace {
    let mut settings = ws.settings.clone();
    settings.cue_templates.clear();
    Workspace {
        id: ws.id,
        name: String::new(),
        settings,
        patches: ws.patches.clone(),
        network_patches: ws.network_patches.clone(),
        midi_patches: ws.midi_patches.clone(),
        input_patches: ws.input_patches.clone(),
        routes: Vec::new(),
        stages: Vec::new(),
        show_mode: false,
        cue_lists: vec![CueList {
            id: CueListId(Uuid::nil()),
            name: String::new(),
            number: None,
            cues: vec![cue],
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        }],
    }
}

fn is_empty(inverse: &Inverse) -> bool {
    matches!(inverse, Command::Transaction { commands } if commands.is_empty())
}

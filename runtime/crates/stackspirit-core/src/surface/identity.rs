//! Surface identity migration: qualify legacy `opencode` surfaces.
//!
//! Before this change every OpenCode surface was recorded as kind `opencode`. The kind
//! vocabulary now separates `opencode-desktop`, `opencode-cli` and `opencode-web`. This module
//! rewrites existing `surfaces` rows (and the `leases` rows that name them) where the stored
//! evidence names the mode, and leaves every other row as legacy `opencode`.
//!
//! The migration is additive and idempotent: it never touches `session_events` payloads, it
//! takes a database backup before its first write, and a second run finds nothing to change.
//! It never guesses: a row whose evidence is absent stays `opencode` and is listed once in a
//! `note` as `opencode-legacy`. The owner can supply evidence with an explicit override.

use std::path::PathBuf;

use serde::Serialize;
use stackspirit_protocol::{Surface, SurfaceFormFactor, SurfaceId, SurfaceKind, default_surface_label_with};
use stackspirit_store::Store;

use super::lease::append_note;
use crate::CoreError;
use crate::deps::Deps;

/// The `kv` key that remembers which legacy surfaces were already reported.
const LEGACY_KV_KEY: &str = "surface_identity.legacy_reported";

/// One surface that was (or, in a dry run, would be) rewritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SurfaceRewrite {
    /// The surface id.
    pub surface: SurfaceId,
    /// Kind before the migration (`opencode`, or `chat` / `antigravity` for a structured override).
    pub from: SurfaceKind,
    /// Kind after the migration.
    pub to: SurfaceKind,
    /// Form factor recorded by the migration (`Antigravity` + `ide`), when one was set.
    pub form_factor: Option<SurfaceFormFactor>,
    /// Which stored evidence decided it (`app`, `metadata`, `label`, `holder`, `override`).
    pub evidence: &'static str,
    /// Lease rows that now report the qualified kind.
    pub leases_updated: usize,
}

/// One owner-supplied identity: a surface and the `client` (+ optional `form_factor`) it becomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityOverride {
    /// The surface to upgrade.
    pub surface: SurfaceId,
    /// The client kind (an OpenCode mode, or `antigravity` and friends).
    pub kind: SurfaceKind,
    /// The form factor, for a client that accepts one.
    pub form_factor: Option<SurfaceFormFactor>,
}

impl IdentityOverride {
    /// Parses `<kind>` or `<client>-<form factor>` (`antigravity-desktop`) for `surface`.
    pub fn parse(surface: SurfaceId, text: &str) -> Option<Self> {
        let (kind, form_factor) = SurfaceKind::parse_qualified(text)?;
        Some(Self {
            surface,
            kind,
            form_factor,
        })
    }
}

/// What one run of the migration did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IdentityMigrationReport {
    /// Where the database backup was written, when any write happened.
    pub backup: Option<PathBuf>,
    /// Rewritten surfaces.
    pub rewritten: Vec<SurfaceRewrite>,
    /// Surfaces left as `opencode-legacy` because no evidence names their mode.
    pub legacy: Vec<SurfaceId>,
    /// `note` events appended.
    pub notes: usize,
    /// True when this run changed nothing.
    pub noop: bool,
}

/// Decides the qualified kind of one legacy surface from its stored evidence.
///
/// Evidence, strongest first: the surface `app` (`opencode-desktop|cli|web`), a `mode` /
/// `surface_mode` / `variant` metadata value, a saved label that names the mode, and a holder
/// that names the mode. Returns the kind and the evidence name.
pub fn classify_surface(surface: &Surface, saved_label: Option<&str>) -> Option<(SurfaceKind, &'static str)> {
    if let Some(kind) = surface.app.as_deref().and_then(SurfaceKind::from_app) {
        return Some((kind, "app"));
    }
    for key in ["mode", "surface_mode", "variant", "kind"] {
        if let Some(kind) = surface
            .metadata
            .get(key)
            .and_then(|value| value.as_str())
            .and_then(mode_from_text)
        {
            return Some((kind, "metadata"));
        }
    }
    if let Some(kind) = saved_label.and_then(mode_from_text) {
        return Some((kind, "label"));
    }
    mode_from_text(&surface.holder).map(|kind| (kind, "holder"))
}

/// Finds an explicit `OpenCode <mode>` or `opencode-<mode>` mention in `text`.
fn mode_from_text(text: &str) -> Option<SurfaceKind> {
    let lower = text.to_ascii_lowercase().replace(['_', '-'], " ");
    let mut found = None;
    for (needle, kind) in [
        ("opencode desktop", SurfaceKind::OpencodeDesktop),
        ("opencode cli", SurfaceKind::OpencodeCli),
        ("opencode tui", SurfaceKind::OpencodeCli),
        ("opencode web", SurfaceKind::OpencodeWeb),
    ] {
        if lower.contains(needle) {
            if found.is_some_and(|existing| existing != kind) {
                return None; // names two modes: ambiguous
            }
            found = Some(kind);
        }
    }
    found
}

/// Rewrites legacy `opencode` surfaces to their qualified kind.
///
/// `overrides` carries owner-supplied evidence (`surface id -> kind`); it wins over stored
/// evidence and may only name an OpenCode mode. With `dry_run` nothing is written, no backup is
/// taken and no note is appended. See [`migrate_surface_identity_with`] for structured
/// `client + form_factor` overrides.
pub fn migrate_surface_identity(
    deps: &Deps,
    store: &Store,
    overrides: &[(SurfaceId, SurfaceKind)],
    dry_run: bool,
) -> Result<IdentityMigrationReport, CoreError> {
    for (_, kind) in overrides {
        if !is_opencode_mode(*kind) {
            return Err(CoreError::Invalid(
                "a surface override must be opencode-desktop, opencode-cli or opencode-web".to_owned(),
            ));
        }
    }
    let overrides: Vec<IdentityOverride> = overrides
        .iter()
        .map(|(surface, kind)| IdentityOverride {
            surface: surface.clone(),
            kind: *kind,
            form_factor: None,
        })
        .collect();
    migrate_surface_identity_with(deps, store, &overrides, dry_run)
}

fn is_opencode_mode(kind: SurfaceKind) -> bool {
    matches!(
        kind,
        SurfaceKind::OpencodeDesktop | SurfaceKind::OpencodeCli | SurfaceKind::OpencodeWeb
    )
}

/// A planned rewrite of one surface.
struct Planned {
    surface: Surface,
    label: Option<String>,
    to: SurfaceKind,
    form_factor: Option<SurfaceFormFactor>,
    evidence: &'static str,
}

/// Rewrites legacy surfaces: OpenCode by evidence or override, and `chat` / `antigravity`
/// surfaces by an explicit structured override (`<id>=antigravity-desktop`).
///
/// An OpenCode override names a mode (`opencode-cli`). A structured override names a client
/// that accepts a form factor plus that form factor; it may only upgrade a legacy `chat` or
/// `antigravity` surface (the client stays in `kind`, the form factor goes in its own column,
/// so no SQL `CHECK` changes). Additive, idempotent and backed up before the first write.
pub fn migrate_surface_identity_with(
    deps: &Deps,
    store: &Store,
    overrides: &[IdentityOverride],
    dry_run: bool,
) -> Result<IdentityMigrationReport, CoreError> {
    for item in overrides {
        let ok = is_opencode_mode(item.kind)
            || (item.kind.accepts_form_factor() && item.kind != SurfaceKind::Opencode)
            || (item.kind == SurfaceKind::Opencode && item.form_factor.is_some());
        if !ok {
            return Err(CoreError::Invalid(
                "a surface override must be opencode-desktop, opencode-cli, opencode-web, or a client with a \
                 form factor such as antigravity-desktop"
                    .to_owned(),
            ));
        }
    }
    let mut report = IdentityMigrationReport::default();
    let mut plan: Vec<Planned> = Vec::new();
    for (surface, label) in store.surfaces_of_kind(SurfaceKind::Opencode)? {
        let item = overrides.iter().find(|item| item.surface == surface.id);
        let decided = match item {
            Some(item) if is_opencode_mode(item.kind) => Some((item.kind, None, "override")),
            Some(item) if item.kind == SurfaceKind::Opencode => Some((item.kind, item.form_factor, "override")),
            Some(_) => {
                return Err(CoreError::Invalid(format!(
                    "surface {} is an opencode surface; use opencode-desktop, opencode-cli or opencode-web",
                    surface.id
                )));
            }
            None => classify_surface(&surface, label.as_deref()).map(|(kind, evidence)| (kind, None, evidence)),
        };
        match decided {
            Some((to, form_factor, evidence)) => plan.push(Planned {
                surface,
                label,
                to,
                form_factor,
                evidence,
            }),
            None => report.legacy.push(surface.id.clone()),
        }
    }
    // Structured overrides for legacy chat / antigravity surfaces.
    for item in overrides {
        if is_opencode_mode(item.kind) || item.kind == SurfaceKind::Opencode {
            continue;
        }
        let Some(surface) = store.surface(&item.surface)? else {
            return Err(CoreError::Invalid(format!("no surface {}", item.surface)));
        };
        if !matches!(surface.kind, SurfaceKind::Chat | SurfaceKind::Antigravity) {
            return Err(CoreError::Invalid(format!(
                "surface {} is {}, not a legacy chat or antigravity surface",
                surface.id,
                surface.kind.display_name()
            )));
        }
        let current = store.surface_form_factor(&surface.id)?;
        if surface.kind == item.kind && current == item.form_factor {
            continue; // already current: idempotent
        }
        let label = store.surface_label(&surface.id)?;
        plan.push(Planned {
            surface,
            label,
            to: item.kind,
            form_factor: item.form_factor,
            evidence: "override",
        });
    }
    let reported: Vec<String> = store
        .kv_get(LEGACY_KV_KEY)?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let new_legacy: Vec<&SurfaceId> = report
        .legacy
        .iter()
        .filter(|id| !reported.iter().any(|seen| seen == id.0.as_str()))
        .collect();

    if plan.is_empty() && new_legacy.is_empty() {
        report.noop = true;
        return Ok(report);
    }
    if dry_run {
        report.rewritten = plan
            .iter()
            .map(|item| SurfaceRewrite {
                surface: item.surface.id.clone(),
                from: item.surface.kind,
                to: item.to,
                form_factor: item.form_factor,
                evidence: item.evidence,
                leases_updated: 0,
            })
            .collect();
        return Ok(report);
    }

    if !plan.is_empty() {
        let stamp: String = deps
            .clock
            .now()
            .as_rfc3339()
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .collect();
        let backup = deps
            .paths
            .backups_dir()
            .join(format!("stackspirit-pre-surface-identity-{stamp}.db"));
        store.backup(&backup)?;
        report.backup = Some(backup);
    }

    for Planned {
        surface,
        label,
        to: kind,
        form_factor,
        evidence,
    } in &plan
    {
        let sessions = store.lease_sessions_of_surface(&surface.id)?;
        let old_form_factor = store.surface_form_factor(&surface.id)?;
        store.set_surface_kind(&surface.id, *kind)?;
        // A saved label that is just the old derived default ("OpenCode · macbook") becomes
        // the qualified one; a label the owner chose is kept.
        let old_default = default_surface_label_with(surface.kind, old_form_factor, &surface.holder, &surface.node);
        let follow_label = label.as_deref().is_none_or(|saved| saved == old_default);
        store.set_surface_form_factor(&surface.id, *form_factor)?;
        if follow_label {
            store.set_surface_label(&surface.id, None)?;
        }
        let leases_updated = store.set_lease_kind_for_surface(&surface.id, *kind)?;
        let mut targets = sessions;
        if let Some(bound) = surface
            .metadata
            .get("session")
            .and_then(|value| value.as_str())
            .and_then(|text| stackspirit_protocol::SessionId::parse(text).ok())
            && !targets.contains(&bound)
        {
            targets.push(bound);
        }
        for session in &targets {
            // Names the surface kind and node only: never a token, code or path.
            let text = format!(
                "surface identity migrated: {} ({}) is now {} (evidence: {evidence})",
                surface.holder,
                surface.node,
                kind.qualified_display_name(*form_factor)
            );
            if store.session(session)?.is_some() {
                append_note(deps, store, session, text)?;
                report.notes += 1;
            }
        }
        report.rewritten.push(SurfaceRewrite {
            surface: surface.id.clone(),
            from: surface.kind,
            to: *kind,
            form_factor: *form_factor,
            evidence,
            leases_updated,
        });
    }

    if !new_legacy.is_empty() {
        let mut all = reported.clone();
        all.extend(new_legacy.iter().map(|id| id.0.clone()));
        store.kv_set(
            LEGACY_KV_KEY,
            &serde_json::to_string(&all).map_err(|error| CoreError::Invalid(error.to_string()))?,
        )?;
        for id in &new_legacy {
            for session in store.lease_sessions_of_surface(id)? {
                append_note(
                    deps,
                    store,
                    &session,
                    "surface identity migration: the OpenCode surface on this session has no recorded mode; \
                     left as opencode-legacy"
                        .to_owned(),
                )?;
                report.notes += 1;
            }
        }
    }
    Ok(report)
}

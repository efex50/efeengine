//! Presentation using the public Rust request model and ordinary UI widgets.

use efeengine_core::mods::NativeMode;
use efeengine_core::mods::consent_request::{
    ChoiceUnavailable, ConsentChange, ConsentChoice, ConsentDependency, ConsentState, ConsentView, DependencyChange, RiskLevel,
};

use super::{Action, ModConsent, Msg, TextKey};
use crate::style::{Color, Edges, Size};
use crate::view::{El, button, column, row, scroll, text};

fn label(choice: ConsentChoice) -> TextKey {
    match choice {
        ConsentChoice::Deny => TextKey::Deny,
        ConsentChoice::RunScript => TextKey::RunScript,
        ConsentChoice::RunFallback => TextKey::Fallback,
        ConsentChoice::AllowNative => TextKey::Native,
    }
}

fn unavailable(reason: ChoiceUnavailable) -> TextKey {
    match reason {
        ChoiceUnavailable::NativePackage => TextKey::NativePackage,
        ChoiceUnavailable::ScriptOnly => TextKey::ScriptOnly,
        ChoiceUnavailable::NativeRequired => TextKey::NativeRequired,
        ChoiceUnavailable::NoFallback => TextKey::NoFallback,
        ChoiceUnavailable::Browser => TextKey::Browser,
        ChoiceUnavailable::HostDisabled => TextKey::HostDisabled,
        ChoiceUnavailable::MissingTarget => TextKey::MissingTarget,
        ChoiceUnavailable::Policy => TextKey::Policy,
    }
}

fn dependency(dep: &ConsentDependency, get: impl Fn(TextKey) -> String) -> String {
    let change = match dep.change {
        DependencyChange::FirstReview => TextKey::First,
        DependencyChange::Unchanged => TextKey::Unchanged,
        DependencyChange::Added => TextKey::Added,
        DependencyChange::Removed => TextKey::Removed,
        DependencyChange::Changed => TextKey::Updated,
    };
    [Some(dep.id.as_str()), dep.requirement.as_deref(), dep.previous_version.as_deref(), dep.version.as_deref(), Some(&get(change))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn details(state: &ModConsent, view: &ConsentView) -> El<Msg> {
    let get = |key| state.labels.get(key).to_owned();
    let state_text = match view.state {
        ConsentState::NeverAsked => TextKey::NeverAsked,
        ConsentState::Approved => TextKey::Approved,
        ConsentState::Denied => TextKey::Denied,
        ConsentState::ChangedSinceApproval => TextKey::Changed,
    };
    let mut body = column()
        .width(Size::Fill)
        .gap(4.0)
        .child(text(get(state_text)).bold(true))
        .child(text(format!("{} {}", get(TextKey::Version), view.version)))
        .child(text(format!("{} · {}", get(TextKey::Source), view.source)));
    if let Some(mode) = view.approved_mode {
        let mode = match mode {
            NativeMode::Off => TextKey::RunScript,
            NativeMode::WasmOnly => TextKey::Fallback,
            NativeMode::InProcess => TextKey::Native,
        };
        body = body.child(text(get(mode)));
    }
    if !view.authors.is_empty() {
        body = body.child(text(format!("{} · {}", get(TextKey::Authors), view.authors.join(", "))));
    }
    if !view.permissions.is_empty() {
        body = body.child(text(get(TextKey::Permissions)).bold(true));
        for permission in &view.permissions {
            let (title, description) = state.labels.permission(permission);
            let risk = match permission.risk {
                RiskLevel::Low => TextKey::Low,
                RiskLevel::Medium => TextKey::Medium,
                RiskLevel::High => TextKey::High,
                RiskLevel::FullAccess => TextKey::FullAccess,
            };
            body = body
                .child(text(format!("{title} · {}", get(risk))).bold(matches!(permission.risk, RiskLevel::High | RiskLevel::FullAccess)))
                .child(text(description));
        }
    }
    body = body.child(text(get(TextKey::Limits)).bold(true)).child(text(format!(
        "{} · {}   {} · {}",
        get(TextKey::Budget),
        view.limits.budget,
        get(TextKey::Pages),
        view.limits.memory_pages
    )));
    if !view.dependencies.is_empty() {
        body = body
            .child(text(get(TextKey::Dependencies)).bold(true))
            .children(view.dependencies.iter().map(|dep| text(dependency(dep, get))));
    }
    if !view.libraries.is_empty() {
        body = body.child(text(get(TextKey::Libraries)).bold(true)).children(view.libraries.iter().map(|library| {
            text(format!(
                "{} · {} · {} · {}",
                library.target,
                library.digest,
                get(if library.separate { TextKey::Separate } else { TextKey::Embedded }),
                get(if library.selected { TextKey::Selected } else { TextKey::OtherTarget }),
            ))
        }));
        body = body.child(text(get(if view.has_fallback { TextKey::FallbackPresent } else { TextKey::FallbackAbsent })));
    }
    if !view.changes.is_empty() {
        body = body.child(text(get(TextKey::Changes)).bold(true)).children(view.changes.iter().map(|change| {
            text(match change {
                ConsentChange::Package => get(TextKey::Package),
                ConsentChange::Version(version) => format!("{} · {version}", get(TextKey::PreviousVersion)),
                ConsentChange::PermissionAdded(id) => format!("{} · {id}", get(TextKey::PermissionAdded)),
                ConsentChange::PermissionRemoved(id) => format!("{} · {id}", get(TextKey::PermissionRemoved)),
                ConsentChange::Limits => get(TextKey::LimitsChanged),
                ConsentChange::Library => get(TextKey::LibraryChanged),
                ConsentChange::Dependency(dep) => dependency(dep, get),
                ConsentChange::Availability => get(TextKey::AvailabilityChanged),
            })
        }));
    }
    body
}

pub(super) fn view(state: &ModConsent) -> El<Msg> {
    let Some(open) = &state.open else { return column() };
    let view = open.request.view();
    let get = |key| state.labels.get(key);
    let mut body = if open.warning {
        column().width(Size::Fill).child(text(get(TextKey::Warning)).bold(true).font_size(22.0))
    } else {
        let mut body = details(state, view);
        for option in &view.options {
            if let Some(reason) = option.unavailable {
                if option.choice == ConsentChoice::RunScript && reason == ChoiceUnavailable::NativePackage {
                    continue;
                }
                if view.libraries.is_empty() && reason == ChoiceUnavailable::ScriptOnly {
                    continue;
                }
                body = body.child(
                    text(format!("{} · {}", get(label(option.choice)), get(unavailable(reason))))
                        .key(format!("unavailable_{:?}", option.choice)),
                );
            }
        }
        body
    };
    body = body.key("body").padding(Edges::all(6.0));
    let buttons = open.actions.iter().enumerate().map(|(index, &action)| {
        let (key, name) = match action {
            Action::Select(ConsentChoice::Deny) => ("deny", TextKey::Deny),
            Action::Select(ConsentChoice::RunScript) => ("script", TextKey::RunScript),
            Action::Select(ConsentChoice::RunFallback) => ("fallback", TextKey::Fallback),
            Action::Select(ConsentChoice::AllowNative) => ("native", TextKey::Native),
            Action::Cancel => ("close", TextKey::Cancel),
            Action::Back => ("back", TextKey::Back),
            Action::Confirm => ("confirm", TextKey::Confirm),
        };
        let item = button(get(name))
            .key(key)
            .min_height(38.0)
            .padding(Edges::all(5.0))
            .enabled(action != Action::Confirm || open.released)
            .on_click(Msg { generation: state.generation, action });
        if index == open.cursor { item.bold(true).background(Color::rgba(0.18, 0.36, 0.57, 1.0)) } else { item }
    });
    column()
        .width(Size::Fill)
        .height(Size::Fill)
        .padding(Edges::all(12.0))
        .gap(6.0)
        .background(Color::rgba(0.10, 0.13, 0.18, 1.0))
        .text_color(Color::rgba(0.96, 0.97, 1.0, 1.0))
        .child(text(get(TextKey::Title)).font_size(21.0).bold(true))
        .child(text(format!("{} ({})", view.name, view.id)).bold(true))
        .child(scroll().key("details").width(Size::Fill).height(Size::Fill).child(body))
        .child(row().width(Size::Fill).gap(5.0).children(buttons))
}

//! View layer of the Debug menu's Console tab.

use crate::debug_types::DebugMsg;
use crate::view::*;
use crate::{Align, Size, column, row};

use super::ConsoleState;

/// Prefixes the first line with `>>> ` and continuation lines with `... `.
pub(crate) fn format_prompt_lines(text: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(if i == 0 { ">>> " } else { "... " });
        out.push_str(line);
    }
    out
}

/// Builds the Console tab body: output log, pending multi-line block (if any), and prompt row.
pub(crate) fn console_tab(c: &ConsoleState) -> El<DebugMsg> {
    let mut log = column![].width(Size::Fill);
    if c.history.is_empty() && c.pending.is_empty() {
        log = log.child(text("(type a Buke line and press Enter)").class("muted").class("wire-row").key("console_empty"));
    }
    for (i, e) in c.history.iter().enumerate() {
        let mut entry =
            column![selectable_text(format_prompt_lines(&e.input), true).key("in").class("wire-text").class("muted").width(Size::Fill)]
                .width(Size::Fill);
        if !e.output.is_empty() {
            let out = selectable_text(e.output.clone(), true).key("out").class("wire-text").width(Size::Fill);
            entry = entry.child(if e.is_error { out.bold(true) } else { out });
        }
        log = log.child(entry.key(format!("h{i}")));
    }
    if !c.pending.is_empty() {
        let mut pending = column![].width(Size::Fill);
        for (i, line) in c.pending.iter().enumerate() {
            let prefix = if i == 0 { ">>> " } else { "... " };
            pending = pending.child(
                selectable_text(format!("{prefix}{line}"), true).key(format!("p{i}")).class("wire-text").class("muted").width(Size::Fill),
            );
        }
        log = log.child(pending.key("pending"));
    }
    let prompt = if c.pending.is_empty() { ">>>" } else { "..." };
    let field = text_input(c.input.clone())
        .class("wire-field")
        .key("input")
        .width(Size::Fill)
        .on_input(DebugMsg::ConsoleInput)
        .on_submit(DebugMsg::ConsoleSubmit)
        .on_focus(DebugMsg::ConsoleFocus);
    column![
        scroll().width(Size::Fill).height(Size::Fill).key("console_scroll").follow_end(true).child(log),
        container().class("separator").key("sep_console"),
        row![text(prompt).class("muted").key("prompt"), field].class("wire-row").align(Align::Center).width(Size::Fill),
    ]
    .width(Size::Fill)
    .height(Size::Fill)
}

//! Builder and style guard handles (`NodeRef` and `StyleMut`) over [`UiTree`].

use std::ops::{Deref, DerefMut};

use super::store::UiTree;
use crate::id::WidgetId;
use crate::journal::UiChange;
use crate::node::NodeKind;
use crate::style::*;

/// Guard from [`UiTree::style_mut`].
pub struct StyleMut<'a> {
    pub(super) tree: &'a mut UiTree,
    pub(super) id: WidgetId,
    pub(super) old: Style,
}

impl Deref for StyleMut<'_> {
    type Target = Style;
    fn deref(&self) -> &Style {
        &self.tree.get(self.id).expect("alive").style
    }
}

impl DerefMut for StyleMut<'_> {
    fn deref_mut(&mut self) -> &mut Style {
        &mut self.tree.get_mut(self.id).expect("alive").style
    }
}

impl Drop for StyleMut<'_> {
    fn drop(&mut self) {
        if self.tree.get(self.id).is_some_and(|n| n.style != self.old) {
            self.tree.push(UiChange::Style(self.id));
        }
    }
}

/// A node being built (or edited): chained setters, then `.id()`.
pub struct NodeRef<'a> {
    pub(super) tree: &'a mut UiTree,
    pub(super) id: WidgetId,
}

macro_rules! def_noderef_style {
    ($($f:ident: $t:ty = $a:ty;)*) => {
        impl NodeRef<'_> {
            $(pub fn $f(self, v: $a) -> Self {
                self.tree.edit_style(self.id, |s| s.$f = Some(v.into()));
                self
            })*
        }
    };
}
style_fields!(def_noderef_style);

impl NodeRef<'_> {
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// Adds a class. Panics are never used here: an unknown class just has no style.
    pub fn class(self, name: &str) -> Self {
        self.tree.add_class(self.id, name);
        self
    }

    pub fn classes(self, names: &[&str]) -> Self {
        self.tree.set_classes(self.id, names);
        self
    }

    /// Sets the key. Panics if another node has it (use [`UiTree::set_key`] to handle that).
    pub fn key(self, key: &str) -> Self {
        if let Err(e) = self.tree.set_key(self.id, key) {
            panic!("NodeRef::key(`{key}`): {e}");
        }
        self
    }

    pub fn visible(self, v: bool) -> Self {
        self.tree.set_visible(self.id, v);
        self
    }

    pub fn enabled(self, v: bool) -> Self {
        self.tree.set_enabled(self.id, v);
        self
    }

    /// A `GpuView` sends `Pointer` signals (no effect on other kinds).
    pub fn pointer_signals(self) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::GpuView { pointer, .. } = k {
                *pointer = true;
            }
        });
        self
    }

    /// Sends `Hover` signals for this node.
    pub fn hover_signals(self) -> Self {
        self.tree.set_hover_signals(self.id, true);
        self
    }

    /// Sets the inline style as a whole.
    pub fn style(self, style: Style) -> Self {
        self.tree.set_style(self.id, style);
        self
    }

    pub fn placeholder(self, p: &str) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::TextInput { placeholder, .. } = k {
                *placeholder = p.to_string();
            }
        });
        self
    }

    pub fn max_len(self, n: u32) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::TextInput { max_len, .. } = k {
                *max_len = n;
            }
        });
        self
    }

    pub fn password(self, on: bool) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::TextInput { password, .. } = k {
                *password = on;
            }
        });
        self
    }

    /// Selectable but not editable (see [`NodeKind::TextInput`]).
    pub fn read_only(self, on: bool) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::TextInput { read_only, .. } = k {
                *read_only = on;
            }
        });
        self
    }

    /// Cut with `...` when it does not fit (see [`NodeKind::TextInput`]).
    pub fn ellipsize(self, on: bool) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::TextInput { ellipsize, .. } = k {
                *ellipsize = on;
            }
        });
        self
    }

    /// A `Scroll` that follows its end (see [`NodeKind::Scroll`]).
    pub fn follow_end(self, on: bool) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::Scroll { follow_end } = k {
                *follow_end = on;
            }
        });
        self
    }

    /// Wrapped over several lines (for a read-only input, see [`NodeKind::TextInput`]).
    pub fn multiline(self, on: bool) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::TextInput { multiline, .. } = k {
                *multiline = on;
            }
        });
        self
    }

    /// Slider step (0 = continuous).
    pub fn step(self, s: f32) -> Self {
        self.tree.edit_kind(self.id, |k| {
            if let NodeKind::Slider { step, .. } = k {
                *step = s.max(0.0);
            }
        });
        self
    }

    /// Creates a child of this node (builders on a handle keep nesting short).
    pub fn child(&mut self, kind: NodeKind) -> NodeRef<'_> {
        self.tree.create(self.id, kind)
    }
}

//! Widget operations of the backend: what has the focus, and scrolling a node into view.

use iced_core::widget::Operation;
use iced_core::widget::operation::{Focusable, Outcome};
use iced_core::{Rectangle, Size};

/// Finds the focused widget that has an id (text inputs; their ids come from `iced_id`).
pub struct FocusProbe {
    pub focus: Option<iced_core::widget::Id>,
    /// Every focusable widget with an id and its bounds (the text inputs).
    pub bounds: Vec<(iced_core::widget::Id, Rectangle)>,
}

impl Operation for FocusProbe {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, id: Option<&iced_core::widget::Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() && id.is_some() {
            self.focus = id.cloned();
        }
        if let Some(id) = id {
            self.bounds.push((id.clone(), bounds));
        }
    }

    fn finish(&self) -> Outcome<()> {
        Outcome::None
    }
}

/// One enclosing `scrollable`, found while traversing the widget tree.
#[derive(Clone)]
struct ScrollInfo {
    id: iced_core::widget::Id,
    /// The scrollable's viewport, in layout (untranslated) coordinates.
    bounds: Rectangle,
    /// The current scroll translation.
    translation: iced_core::Vector,
    /// Where the content is laid out (filled in from the scrollable's `container` report).
    content_origin: iced_core::Point,
}

/// Finds the target widget and its nearest enclosing scrollable, computing the [`AbsoluteOffset`]
/// that brings the target minimally into view. The result is applied afterwards with
/// `operation::scrollable::scroll_to`.
pub struct ScrollToOp {
    target: iced_core::widget::Id,
    /// Enclosing scrollables, outer to inner.
    stack: Vec<ScrollInfo>,
    /// A scrollable whose `scrollable` ran and whose content is traversed next.
    pending: Option<ScrollInfo>,
    /// `(scrollable id, offset)` once the target is located.
    pub result: Option<(iced_core::widget::Id, iced_core::widget::operation::scrollable::AbsoluteOffset<Option<f32>>)>,
}

impl ScrollToOp {
    pub fn new(target: iced_core::widget::Id) -> Self {
        Self { target, stack: Vec::new(), pending: None, result: None }
    }

    fn try_scroll(&mut self, target_bounds: Rectangle, enclosing: Option<ScrollInfo>) {
        if self.result.is_some() {
            return;
        }
        let Some(enclosing) = enclosing else { return };
        let cx = target_bounds.x - enclosing.content_origin.x;
        let cy = target_bounds.y - enclosing.content_origin.y;
        let (tx, ty) = (enclosing.translation.x, enclosing.translation.y);
        let (bw, bh) = (enclosing.bounds.width, enclosing.bounds.height);

        let nx = if cx < tx {
            cx
        } else if cx + target_bounds.width > tx + bw {
            cx + target_bounds.width - bw
        } else {
            tx
        };
        let ny = if cy < ty {
            cy
        } else if cy + target_bounds.height > ty + bh {
            cy + target_bounds.height - bh
        } else {
            ty
        };

        self.result = Some((enclosing.id.clone(), iced_core::widget::operation::scrollable::AbsoluteOffset { x: Some(nx), y: Some(ny) }));
    }
}

impl Operation for ScrollToOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if let Some(info) = self.pending.take() {
            self.stack.push(info);
            operate(self);
            self.stack.pop();
        } else {
            operate(self);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&iced_core::widget::Id>,
        bounds: Rectangle,
        _content: Size,
        translation: iced_core::Vector,
        _state: &mut dyn iced_core::widget::operation::Scrollable,
    ) {
        if let Some(id) = id {
            if *id == self.target {
                // The target is itself a scrollable: bring its viewport into view in its parent.
                let enclosing = self.stack.last().cloned();
                self.try_scroll(bounds, enclosing);
                return;
            }
            self.pending = Some(ScrollInfo { id: id.clone(), bounds, translation, content_origin: bounds.position() });
        }
    }

    fn container(&mut self, id: Option<&iced_core::widget::Id>, bounds: Rectangle, _viewport: &Rectangle) {
        // A scrollable reports its content bounds as a `container` with its own id right after
        // `scrollable`; that is where its content origin lives.
        if let (Some(info), Some(id)) = (&mut self.pending, id)
            && *id == info.id
        {
            info.content_origin = bounds.position();
        }
        // The target: every focusable widget reports itself as a container (`focusable.rs`).
        if id == Some(&self.target) {
            let enclosing = self.stack.last().cloned();
            self.try_scroll(bounds, enclosing);
        }
    }
}

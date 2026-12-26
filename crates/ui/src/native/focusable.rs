//! The wrapper around every widget that takes part in keyboard focus. iced's buttons, checkboxes
//! and sliders are not focusable, so the backend keeps the focus itself; this wrapper tells it
//! about presses, draws the ring iced has no style for and reports the bounds under the node's
//! id (for scrolling it into view).

use iced_core::layout::{self, Layout};
use iced_core::widget::{Id, Operation, Tree};
use iced_core::{Border, Color, Element, Event, Length, Rectangle, Shell, Size, Vector, Widget, mouse, overlay, renderer, touch};

pub struct Focusable<'a, M, T, R> {
    id: Id,
    on_press: M,
    /// Drawn over the widget.
    ring: Option<Border>,
    inner: Element<'a, M, T, R>,
}

impl<'a, M, T, R> Focusable<'a, M, T, R> {
    pub fn new(id: Id, on_press: M, ring: Option<Border>, inner: Element<'a, M, T, R>) -> Self {
        Self { id, on_press, ring, inner }
    }
}

impl<M: Clone, T, R> Widget<M, T, R> for Focusable<'_, M, T, R>
where
    R: iced_core::Renderer,
{
    fn size(&self) -> Size<Length> {
        self.inner.size()
    }

    fn diff(&mut self, t: &mut Tree) {
        if t.children.len() != 1 {
            t.children = vec![Tree::new(&self.inner)];
        }
        t.children[0].diff(&mut self.inner);
    }

    fn layout(&mut self, t: &mut Tree, renderer: &R, limits: &layout::Limits) {
        self.inner.layout(&mut t.children[0], renderer, limits);
        t.size = t.children[0].size;
    }

    fn draw(
        &self,
        t: &Tree,
        renderer: &mut R,
        theme: &T,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some((l, c)) = layout.iter(&t.children).next() {
            self.inner.draw(c, renderer, theme, style, l, cursor, viewport);
        }
        if let Some(border) = self.ring {
            renderer.with_layer(*viewport, |r| {
                r.fill_quad(renderer::Quad { bounds: layout.bounds(), border, ..renderer::Quad::default() }, Color::TRANSPARENT);
            });
        }
    }

    fn operate(&mut self, t: &mut Tree, layout: Layout, viewport: &Rectangle, renderer: &R, op: &mut dyn Operation) {
        op.container(Some(&self.id), layout.bounds(), viewport);
        if let Some((l, c)) = layout.iter_mut(&mut t.children).next() {
            self.inner.operate(c, l, viewport, renderer, op);
        }
    }

    fn update(
        &mut self,
        t: &mut Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &R,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let press = matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) | Event::Touch(touch::Event::FingerPressed { .. })
        );
        if press && cursor.is_over(layout.bounds()) {
            shell.publish(self.on_press.clone());
        }
        if let Some((l, c)) = layout.iter_mut(&mut t.children).next() {
            self.inner.update(c, event, l, cursor, renderer, shell, viewport);
        }
    }

    fn mouse_interaction(&self, t: &Tree, layout: Layout, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &R) -> mouse::Interaction {
        match layout.iter(&t.children).next() {
            Some((l, c)) => self.inner.mouse_interaction(c, l, cursor, viewport, renderer),
            None => mouse::Interaction::None,
        }
    }

    fn overlay<'b>(
        &'b mut self,
        t: &'b mut Tree,
        layout: Layout,
        renderer: &R,
        viewport: &Rectangle,
        translation: Vector,
        window: Size,
    ) -> Vec<overlay::Element<'b, M, T, R>> {
        match layout.iter_mut(&mut t.children).next() {
            Some((l, c)) => self.inner.overlay(c, l, renderer, viewport, translation, window),
            None => Vec::new(),
        }
    }
}

impl<M: Clone, T, R> iced_core::widget::Meta for Focusable<'_, M, T, R> {}

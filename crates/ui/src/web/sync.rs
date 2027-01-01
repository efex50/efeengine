//! Tree-to-DOM synchronization, GPU view painting, font loading and drop cleanup.

use efeengine_core::render::{ExtraSurface, Gpu};
use wasm_bindgen::JsCast;
use web_sys::{FontFace, HtmlCanvasElement, HtmlElement, HtmlInputElement, HtmlTextAreaElement};

use super::state::{Entry, GpuViewState, ID_ATTR, Inner, apply_decls, draw_image, set_flag, warn};
use crate::backend::{ImageIdExt, UiBackendCx};
use crate::css;
use crate::dom_plan;
use crate::id::WidgetId;
use crate::journal::UiChange;
use crate::node::{ImageFit, KindTag, NodeKind};
use crate::painter::ViewTarget;
use crate::style::FontId;
use crate::theme::Theme;
use crate::tree::UiTree;

impl Inner {
    // ----- sync ------------------------------------------------------------------------------

    pub(super) fn sync(&mut self, tree: &UiTree, changes: &[UiChange], theme: &Theme, cx: &mut UiBackendCx) {
        let mut restyle_all = false;
        if !self.theme_written {
            self.theme_style.set_text_content(Some(&css::theme_state_stylesheet(theme)));
            self.theme_written = true;
        }
        self.nine.sync(&self.root, tree, theme, cx);
        let mut dirty_parents: Vec<WidgetId> = Vec::new();
        for ch in changes {
            match *ch {
                UiChange::Created(id) => {
                    if tree.get(id).is_none() || tree.window_of(id) != Some(self.window) {
                        continue;
                    }
                    self.create(tree, id, cx);
                    match tree.parent(id) {
                        Some(p) => dirty_parents.push(p),
                        None => self.attach_layer(tree, id),
                    }
                }
                UiChange::Removed(id) => self.remove(id),
                UiChange::Moved { parent, .. } => {
                    if self.entries.contains_key(&parent) {
                        dirty_parents.push(parent)
                    }
                }
                UiChange::Kind(id) => self.apply_kind(tree, id, cx),
                UiChange::Style(id) | UiChange::Classes(id) => {
                    let old = self.entries.get(&id).map(|e| e.dir);
                    self.restyle(tree, id);
                    // A direction change moves every child's Fill mapping: restyle them too.
                    if old != self.entries.get(&id).map(|e| e.dir) {
                        for c in tree.children(id) {
                            self.restyle(tree, *c);
                        }
                    }
                }
                UiChange::Visible(id) => self.apply_visible(tree, id),
                UiChange::Enabled(id) => {
                    for n in tree.subtree(id) {
                        self.apply_disabled(tree, n);
                        self.restyle(tree, n);
                    }
                }
                UiChange::HoverSignals(id) => {
                    if !self.entries.contains_key(&id) {
                        continue;
                    }
                    let bits = id.to_bits();
                    let mut sh = self.shared.borrow_mut();
                    if tree.get(id).is_some_and(|n| n.hover_signals()) {
                        sh.hover.insert(bits);
                    } else {
                        sh.hover.remove(&bits);
                    }
                }
                UiChange::Layer(id) => {
                    let mine = tree.window_of(id) == Some(self.window);
                    let has = self.entries.contains_key(&id);
                    if mine && !has {
                        // The layer moved into this window: build it.
                        let nodes = tree.subtree(id);
                        for n in &nodes {
                            self.create(tree, *n, cx);
                        }
                        for n in &nodes {
                            self.place_children(tree, *n);
                        }
                        self.attach_layer(tree, id);
                    } else if !mine && has {
                        // The layer moved to another window: drop its elements here.
                        for n in tree.subtree(id) {
                            self.remove(n);
                        }
                    } else if mine {
                        self.restyle(tree, id);
                        self.sync_backdrop(tree, id);
                    }
                }
                UiChange::Theme => {
                    self.theme_style.set_text_content(Some(&css::theme_state_stylesheet(theme)));
                    restyle_all = true;
                }
                UiChange::Font(id) => self.install_font(tree, id),
                UiChange::Blur(w) => {
                    // `UiTree::blur`: the focused element of this backend's root loses focus; the
                    // browser fires `focusout`, which reports `Focus(false)`.
                    if w.is_none_or(|w| w == self.window)
                        && let Some(a) = self.document.active_element()
                        && self.root.contains(Some(&a))
                        && let Ok(h) = a.dyn_into::<HtmlElement>()
                    {
                        let _ = h.blur();
                    }
                }
                UiChange::ScrollTo(id) => {
                    let Some(e) = self.entries.get(&id) else { continue };
                    // Our own programmatic scroll must not read as a user scroll that unpins a
                    // `follow_end` ancestor: mark every ancestor scroll container first.
                    {
                        let mut sh = self.shared.borrow_mut();
                        let mut cur = e.el.parent_element();
                        while let Some(el) = cur {
                            if let Some(bits) = el.get_attribute(ID_ATTR).and_then(|s| s.parse::<u64>().ok())
                                && sh.kinds.get(&bits) == Some(&KindTag::Scroll)
                            {
                                sh.own_scroll.insert(bits);
                            }
                            if el == *self.root {
                                break;
                            }
                            cur = el.parent_element();
                        }
                    }
                    let opts = web_sys::ScrollIntoViewOptions::new();
                    opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
                    e.el.scroll_into_view_with_scroll_into_view_options(&opts);
                }
            }
        }
        // Fonts registered before the first sync (and any the journal missed): load what is not
        // loaded yet. A font loaded in this sync is already in the map, so it is skipped here.
        for i in 0..tree.fonts().len() {
            let id = FontId(i as u32);
            if !self.fonts.contains_key(&id) {
                self.install_font(tree, id);
            }
        }
        if restyle_all {
            let ids: Vec<WidgetId> = self.entries.keys().copied().collect();
            for id in ids {
                self.restyle(tree, id);
            }
        }
        dirty_parents.sort();
        dirty_parents.dedup();
        for p in dirty_parents {
            self.place_children(tree, p);
        }
    }

    /// Paints every shown GPU view into its own canvas (API.md section 17.2 / 17.3).
    pub(super) fn paint_gpu_views(&mut self, gpu: &Gpu) {
        let Some(painters) = self.painters.clone() else { return };
        let Some(window) = web_sys::window() else { return };
        let dpr = (window.device_pixel_ratio() as f32).max(0.01);
        for (id, e) in self.entries.iter_mut() {
            let (Some(g), Ok(canvas)) = (&mut e.gpu, e.el.clone().dyn_into::<HtmlCanvasElement>()) else { continue };
            // A hidden node (or one under a hidden ancestor) is `display: none`: no client box.
            let size =
                ((e.el.client_width().max(0) as f32 * dpr).round() as u32, (e.el.client_height().max(0) as f32 * dpr).round() as u32);
            if size.0 == 0 || size.1 == 0 {
                continue;
            }
            if !painters.contains(&g.painter) {
                if self.warned.insert(g.painter.clone()) {
                    warn(&format!(
                        "GPU view uses painter \"{}\" but none is registered (add_ui_painter); the view stays transparent",
                        g.painter
                    ));
                }
                continue;
            }
            if g.surface.is_none() {
                g.surface = Some(match ExtraSurface::for_canvas(gpu, canvas) {
                    Ok(s) => Ok(s),
                    Err(err) => {
                        warn(&format!("could not create the surface of a GPU view: {err}"));
                        Err(())
                    }
                });
            }
            let Some(Ok(surface)) = g.surface.as_mut() else { continue };
            let format = surface.format();
            let key = (size, dpr.to_bits(), format);
            if g.seen.is_none_or(|(s, d, _)| (s, d) != (size, dpr.to_bits())) {
                surface.resize(gpu, size);
            }
            let Some(frame) = surface.acquire(gpu) else { continue };
            let target = ViewTarget { view: &frame.view, format, size, scale: dpr, widget: *id };
            let changed = g.seen != Some(key);
            let mut encoder = gpu.device.create_command_encoder(&efeengine_core::wgpu::CommandEncoderDescriptor::default());
            let _ = painters.with(&g.painter, |p| {
                if changed {
                    p.resize(gpu, &target);
                }
                p.paint(gpu, &mut encoder, &target);
            });
            g.seen = Some(key);
            let _ = gpu.queue.submit([encoder.finish()]);
            surface.present(gpu, frame);
        }
    }

    /// Creates the `FontFace` for a registered font, adds it to `document.fonts` and sets
    /// `--efui-font-{id}` on the layer element, which css.rs's `font-family` reads. A font id
    /// loaded again replaces the old face.
    fn install_font(&mut self, tree: &UiTree, id: FontId) {
        let Some(font) = tree.font(id) else { return };
        let family = format!("efui-font-{}", id.0);
        let face = match FontFace::new_with_u8_array(&family, &font.bytes[..]) {
            Ok(face) => face,
            Err(_) => {
                warn(&format!("could not create the font face for {}", font.name));
                return;
            }
        };
        // The promise is not awaited: the face is usable once it resolves, and the fallback
        // font shows until then.
        let _ = face.load();
        let set = self.document.fonts();
        if set.add(&face).is_err() {
            warn("could not add the font to document.fonts");
        }
        if let Some(old) = self.fonts.insert(id, face) {
            let _ = set.delete(&old);
        }
        let value = format!("\"{family}\", sans-serif");
        let _ = self.root.style().set_property(&format!("--efui-font-{}", id.0), &value);
    }

    fn make_element(&self, tag: &str) -> Option<HtmlElement> {
        self.document.create_element(tag).ok()?.dyn_into().ok()
    }

    fn create(&mut self, tree: &UiTree, id: WidgetId, cx: &UiBackendCx) {
        let Some(node) = tree.get(id) else { return };
        let Some(el) = self.make_element(dom_plan::element_tag(node.kind())) else {
            warn("could not create an element");
            return;
        };
        let mut entry = Entry {
            el: el.clone(),
            input: None,
            label_span: None,
            label_text: None,
            decls: Vec::new(),
            dir: crate::style::Direction::Column,
            backdrop: None,
            gpu: None,
        };
        match node.kind() {
            NodeKind::Button { .. } => {
                let _ = el.set_attribute("type", "button");
                // Shown until the button gets tree children (place_children swaps them in).
                let t = self.document.create_text_node("");
                let _ = el.append_child(&t);
                entry.label_text = Some(t);
            }
            NodeKind::Checkbox { .. } => {
                if let (Some(input), Some(span)) = (self.make_element("input"), self.make_element("span")) {
                    let _ = input.set_attribute("type", "checkbox");
                    let _ = el.append_child(&input);
                    let _ = el.append_child(&span);
                    entry.input = input.dyn_into().ok();
                    entry.label_span = Some(span);
                }
            }
            NodeKind::Slider { .. } => {
                let _ = el.set_attribute("type", "range");
            }
            NodeKind::TextInput { multiline: true, .. } => {} // a `<textarea>`, no `type`
            NodeKind::TextInput { .. } => {
                let _ = el.set_attribute("type", "text");
            }
            NodeKind::Image { .. } => {}
            _ => {}
        }
        let bits = id.to_bits();
        let _ = el.set_attribute(ID_ATTR, &bits.to_string());
        {
            let mut sh = self.shared.borrow_mut();
            sh.kinds.insert(bits, node.tag());
            if node.hover_signals() {
                sh.hover.insert(bits);
            }
        }
        self.entries.insert(id, entry);
        self.apply_kind(tree, id, cx);
        self.apply_visible(tree, id);
        self.apply_disabled(tree, id);
        self.restyle(tree, id);
        self.sync_backdrop(tree, id);
    }

    fn attach_layer(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(e) = self.entries.get(&id) else { return };
        let _ = self.root.append_child(&e.el);
        self.sync_backdrop(tree, id);
    }

    fn remove(&mut self, id: WidgetId) {
        if let Some(e) = self.entries.remove(&id) {
            e.el.remove();
            if let Some((b, _)) = e.backdrop {
                b.remove();
            }
        }
        let bits = id.to_bits();
        let mut sh = self.shared.borrow_mut();
        sh.kinds.remove(&bits);
        sh.hover.remove(&bits);
        sh.following.remove(&bits);
        sh.pinned.remove(&bits);
        drop(sh);
        self.trunc.remove(&id);
    }

    /// Orders the DOM children of `parent` like `tree.children(parent)`. A button without
    /// children shows its label text instead; checkboxes, sliders, inputs and images have no
    /// DOM children from the tree.
    fn place_children(&mut self, tree: &UiTree, parent: WidgetId) {
        let Some(pe) = self.entries.get(&parent) else { return };
        let kind = tree.kind(parent);
        if !matches!(kind, Some(NodeKind::Container | NodeKind::Scroll { .. } | NodeKind::Button { .. })) {
            return;
        }
        let mut wanted: Vec<web_sys::Node> =
            tree.children(parent).iter().filter_map(|c| self.entries.get(c)).map(|e| e.el.clone().into()).collect();
        if wanted.is_empty()
            && let Some(t) = &pe.label_text
        {
            wanted.push(t.clone().into());
        }
        let el = pe.el.clone();
        let mut cursor = el.first_child();
        for w in &wanted {
            if cursor.as_ref() == Some(w) {
                cursor = w.next_sibling();
            } else {
                let _ = el.insert_before(w, cursor.as_ref());
            }
        }
        while let Some(c) = cursor {
            cursor = c.next_sibling();
            let _ = el.remove_child(&c);
        }
    }

    fn apply_kind(&mut self, tree: &UiTree, id: WidgetId, cx: &UiBackendCx) {
        let (Some(e), Some(kind)) = (self.entries.get_mut(&id), tree.kind(id)) else { return };
        match kind {
            NodeKind::Text { text } => {
                if e.el.text_content().as_deref() != Some(text) {
                    e.el.set_text_content(Some(text));
                }
            }
            NodeKind::Button { label } => {
                if let Some(t) = &e.label_text
                    && t.data() != *label
                {
                    t.set_data(label);
                }
            }
            NodeKind::Checkbox { label, checked } => {
                if let Some(i) = &e.input {
                    i.set_checked(*checked);
                }
                if let Some(s) = &e.label_span
                    && s.text_content().as_deref() != Some(label)
                {
                    s.set_text_content(Some(label));
                }
            }
            NodeKind::Slider { min, max, step, value } => {
                if let Ok(i) = e.el.clone().dyn_into::<HtmlInputElement>() {
                    i.set_min(&min.to_string());
                    i.set_max(&max.to_string());
                    i.set_step(&if *step > 0.0 { step.to_string() } else { "any".to_string() });
                    i.set_value(&value.to_string());
                }
            }
            NodeKind::TextInput { value, multiline: true, read_only, .. } => {
                if let Ok(t) = e.el.clone().dyn_into::<HtmlTextAreaElement>() {
                    t.set_read_only(*read_only);
                    // Grows with the text (no inner scrollbar, no resize grip).
                    let style = t.style();
                    let _ = style.set_property("field-sizing", "content");
                    let _ = style.set_property("resize", "none");
                    if t.value() != *value {
                        t.set_value(value);
                    }
                }
            }
            NodeKind::TextInput { value, placeholder, max_len, password, read_only, ellipsize, .. } => {
                if let Ok(i) = e.el.clone().dyn_into::<HtmlInputElement>() {
                    i.set_read_only(*read_only);
                    // An unfocused input shows `...` (the browser's ellipsis) where the text is cut.
                    let _ = i.style().set_property("text-overflow", if *ellipsize { "ellipsis" } else { "clip" });
                    if *ellipsize {
                        self.trunc.entry(id).or_insert(false);
                    } else {
                        self.trunc.remove(&id);
                    }
                    i.set_type(if *password { "password" } else { "text" });
                    i.set_placeholder(placeholder);
                    if *max_len > 0 {
                        i.set_max_length(*max_len as i32);
                    } else {
                        let _ = i.remove_attribute("maxlength");
                    }
                    // Not while it already shows the value: a write would move the caret.
                    if i.value() != *value {
                        i.set_value(value);
                    }
                }
            }
            NodeKind::Image { texture, fit } => {
                let style = e.el.style();
                let _ = style.set_property(
                    "object-fit",
                    match fit {
                        ImageFit::Contain => "contain",
                        ImageFit::Cover => "cover",
                        ImageFit::Fill => "fill",
                        ImageFit::None => "none",
                    },
                );
                if let Some((_, img)) = cx.images.iter().find(|(h, _)| *h == texture.texture()) {
                    draw_image(&e.el, img.size(), img.rgba8());
                }
            }
            NodeKind::GpuView { painter, pointer } => {
                match &mut e.gpu {
                    Some(g) => g.painter = painter.clone(),
                    None => e.gpu = Some(GpuViewState { painter: painter.clone(), surface: None, seen: None }),
                }
                // No page gestures (scroll, zoom) on a view that wants the pointer.
                let _ = e.el.style().set_property("touch-action", if *pointer { "none" } else { "auto" });
            }
            NodeKind::Container => {}
            NodeKind::Scroll { follow_end } => {
                // A node that starts following sticks to its end (see `Inner::follow_scrolls`).
                let bits = id.to_bits();
                let mut sh = self.shared.borrow_mut();
                if *follow_end {
                    if sh.following.insert(bits) {
                        sh.pinned.insert(bits);
                    }
                } else {
                    sh.following.remove(&bits);
                    sh.pinned.remove(&bits);
                }
            }
        }
    }

    fn apply_visible(&mut self, tree: &UiTree, id: WidgetId) {
        let (Some(e), Some(n)) = (self.entries.get(&id), tree.get(id)) else { return };
        set_flag(&e.el, "hidden", !n.visible());
        if let Some((b, _)) = &e.backdrop {
            set_flag(b, "hidden", !n.visible());
        }
    }

    fn apply_disabled(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(e) = self.entries.get(&id) else { return };
        let off = dom_plan::effectively_disabled(tree, id);
        set_flag(&e.el, css::DISABLED_ATTR, off);
        match tree.kind(id) {
            Some(NodeKind::Button { .. } | NodeKind::Slider { .. } | NodeKind::TextInput { .. }) => set_flag(&e.el, "disabled", off),
            Some(NodeKind::Checkbox { .. }) => {
                if let Some(i) = &e.input {
                    set_flag(i, "disabled", off);
                }
            }
            _ => {}
        }
    }

    /// Writes the class attribute and the changed inline properties of one node.
    fn restyle(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(e) = self.entries.get_mut(&id) else { return };
        let _ = e.el.set_attribute("class", &dom_plan::class_attr(tree, id));
        let new = dom_plan::node_decls(tree, id);
        apply_decls(&e.el, &e.decls, &new);
        e.decls = new;
        e.dir = dom_plan::direction_of(tree, id);
    }

    /// A modal layer root gets a transparent full-window element below it that takes the
    /// pointer events (a layer root itself lets them through); other layers have none.
    fn sync_backdrop(&mut self, tree: &UiTree, id: WidgetId) {
        let Some(layer) = tree.get(id).and_then(|n| n.layer().copied()) else { return };
        let Some(el) = self.make_element("div") else { return };
        let Some(e) = self.entries.get_mut(&id) else { return };
        if !layer.modal {
            if let Some((b, _)) = e.backdrop.take() {
                b.remove();
            }
            return;
        }
        let new = dom_plan::backdrop_decls(&layer);
        let hidden = tree.get(id).is_some_and(|n| !n.visible());
        match &mut e.backdrop {
            Some((b, old)) => {
                apply_decls(b, old, &new);
                *old = new;
                set_flag(b, "hidden", hidden);
            }
            None => {
                let _ = el.set_attribute("class", "efui efui-backdrop");
                apply_decls(&el, &[], &new);
                set_flag(&el, "hidden", hidden);
                let _ = self.root.insert_before(&el, Some(&e.el));
                e.backdrop = Some((el, new));
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        for l in self.listeners.drain(..) {
            let _ = l.target.remove_event_listener_with_callback_and_bool(l.kind, l.closure.as_ref().unchecked_ref(), l.capture);
        }
        // Secondary windows own their generated `div[data-efui-window]`; the page owns window 0's `#ui`.
        if self.window != 0 {
            self.root.remove();
        }
    }
}

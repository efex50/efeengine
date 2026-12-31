//! Way 3: `iced_wgpu` directly on the engine's `wgpu::Device` (no `efeengine-ui`).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use efeengine_core::input::{ElementState, Filter, InputCapture, InputEvent, InputEventKind, InputFilter, MouseButton};
use efeengine_core::prelude::*;
use efeengine_core::render::{Gpu, RenderOverlay};
use efeengine_core::wgpu;
use iced_core::event::Status;
use iced_core::time::Instant;
use iced_core::{
    Background, Border, Color, Element, Event, Length, Padding, Point, Size, Theme, Widget as _, mouse, renderer, shell, window,
};
use iced_runtime::user_interface::{self, UserInterface};
use iced_wgpu::graphics::{Shell, Viewport};
use iced_wgpu::{Engine as IcedEngine, Renderer};
use iced_widget::{button, container, mouse_area, text};

use crate::{BUTTON_RECT, Counters};

/// Colour of the iced button (vivid blue, distinct from the dark slate scene).
pub const BUTTON_COLOR: Color = Color::from_rgb(0.17, 0.49, 0.91);
const BUTTON_HOVER_COLOR: Color = Color::from_rgb(0.28, 0.59, 0.96);

#[derive(Clone, Debug)]
enum Msg {
    Click,
    Enter,
    Exit,
}

struct GpuState {
    renderer: Renderer,
    viewport: Viewport,
}

struct State {
    gpu: Option<GpuState>,
    cache: user_interface::Cache,
    cursor: mouse::Cursor,
    logical: Size,
    scale: f32,
    over: bool,
    over_flag: Arc<AtomicBool>,
    ui_clicks: Arc<AtomicU32>,
}

impl State {
    fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Click => {
                self.ui_clicks.fetch_add(1, Ordering::Relaxed);
            }
            Msg::Enter => self.over = true,
            Msg::Exit => self.over = false,
        }
        self.over_flag.store(self.over, Ordering::Relaxed);
    }

    fn update(&mut self, events: &[Event], draw: Option<(&Gpu, &wgpu::TextureView)>) -> Vec<Status> {
        let cursor = self.cursor;
        let logical = self.logical;
        let Some(g) = self.gpu.as_mut() else { return Vec::new() };
        let mut bus = shell::Bus::new();
        let mut ui = UserInterface::build(
            Self::build_view(self.ui_clicks.load(Ordering::Relaxed)),
            logical,
            std::mem::take(&mut self.cache),
            &mut g.renderer,
        );
        let (_, statuses) = ui.update(&window::Headless, &shell::Waker::noop(), events, cursor, &mut g.renderer, &mut bus);
        if let Some((gpu, target)) = draw {
            ui.draw(&mut g.renderer, &Theme::Dark, &renderer::Style { text_color: Color::WHITE }, cursor);
            self.cache = ui.into_cache();
            let _ = g.renderer.present(None, gpu.surface_format, target, &g.viewport);
        } else {
            self.cache = ui.into_cache();
        }
        for msg in bus {
            self.apply(msg);
        }
        statuses
    }

    fn build_view<'a>(count: u32) -> Element<'a, Msg, Theme, Renderer> {
        let btn = button(text(format!("iced: {count}")).color(Color::WHITE))
            .width(Length::Fixed(BUTTON_RECT.2))
            .height(Length::Fixed(BUTTON_RECT.3))
            .on_press(Msg::Click)
            .style(|_theme, status| button::Style {
                background: Some(Background::Color(match status {
                    button::Status::Hovered | button::Status::Pressed => BUTTON_HOVER_COLOR,
                    _ => BUTTON_COLOR,
                })),
                text_color: Color::WHITE,
                border: Border { radius: 6.0.into(), ..Border::default() },
                ..button::Style::default()
            });
        let area = mouse_area(btn).on_enter(Msg::Enter).on_exit(Msg::Exit);
        container(area).padding(Padding { top: BUTTON_RECT.1, left: BUTTON_RECT.0, right: 0.0, bottom: 0.0 })._boxed()
    }

    fn set_viewport(&mut self, gpu: &Gpu) {
        let scale = gpu.scale_factor.max(0.01);
        let vp = Viewport::with_physical_size(
            Size::new(gpu.size.0.max(1), gpu.size.1.max(1)),
            renderer::Scale { window: scale, application: 1.0 },
        );
        self.logical = vp.logical_size();
        self.scale = scale;
        if let Some(g) = self.gpu.as_mut() {
            g.viewport = vp;
        }
    }

    fn to_logical(&self, pos: (f32, f32)) -> Point {
        Point::new(pos.0 / self.scale, pos.1 / self.scale)
    }
}

struct IcedFilter {
    state: Rc<RefCell<State>>,
}

impl InputFilter for IcedFilter {
    fn filter(&mut self, ev: &InputEvent) -> Filter {
        if !ev.window.is_main() {
            return Filter::Pass;
        }
        let Ok(mut st) = self.state.try_borrow_mut() else { return Filter::Pass };
        if st.gpu.is_none() {
            return Filter::Pass;
        }
        let mut events = Vec::new();
        match &ev.kind {
            InputEventKind::MouseMotion { pos, .. } => {
                let p = st.to_logical(*pos);
                st.cursor = mouse::Cursor::Available(p);
                events.push(Event::Mouse(mouse::Event::CursorMoved { position: p }));
            }
            InputEventKind::MouseButton { button: MouseButton::Left, state, pos } => {
                let p = st.to_logical(*pos);
                st.cursor = mouse::Cursor::Available(p);
                events.push(Event::Mouse(mouse::Event::CursorMoved { position: p }));
                events.push(Event::Mouse(match state {
                    ElementState::Pressed => mouse::Event::ButtonPressed(mouse::Button::Left),
                    ElementState::Released => mouse::Event::ButtonReleased(mouse::Button::Left),
                }));
            }
            _ => return Filter::Pass,
        }
        let statuses = st.update(&events, None);
        if statuses.contains(&Status::Captured) || st.over { Filter::Captured } else { Filter::Pass }
    }
}

struct IcedOverlay {
    state: Rc<RefCell<State>>,
}

impl RenderOverlay for IcedOverlay {
    fn init(&mut self, gpu: &Gpu) {
        if gpu.window != 0 {
            return;
        }
        let mut st = self.state.borrow_mut();
        let engine = IcedEngine::new(gpu.adapter, gpu.device.clone(), gpu.queue.clone(), gpu.surface_format, None, Shell::headless());
        let renderer = Renderer::new(engine, renderer::Settings::default());
        let viewport = Viewport::with_physical_size(Size::new(1, 1), renderer::Scale { window: 1.0, application: 1.0 });
        st.gpu = Some(GpuState { renderer, viewport });
        st.set_viewport(gpu);
    }

    fn resize(&mut self, gpu: &Gpu) {
        if gpu.window == 0 {
            self.state.borrow_mut().set_viewport(gpu);
        }
    }

    fn render(&mut self, gpu: &Gpu, target: &wgpu::TextureView) {
        if gpu.window != 0 {
            return;
        }
        let mut st = self.state.borrow_mut();
        if st.gpu.is_none() {
            return;
        }
        let _ = st.update(&[Event::Window(window::Event::RedrawRequested(Instant::now()))], Some((gpu, target)));
    }
}

pub fn install(engine: &mut Engine, counters: &Counters) {
    let over_flag = Arc::new(AtomicBool::new(false));
    let state = Rc::new(RefCell::new(State {
        gpu: None,
        cache: user_interface::Cache::new(),
        cursor: mouse::Cursor::Unavailable,
        logical: Size::new(0.0, 0.0),
        scale: 1.0,
        over: false,
        over_flag: over_flag.clone(),
        ui_clicks: counters.ui_clicks.clone(),
    }));
    engine.add_input_filter(IcedFilter { state: state.clone() });
    engine.add_render_overlay(IcedOverlay { state });
    engine
        .add_system(Stage::PreUpdate, move |cx| {
            cx.input.set_capture(InputCapture { pointer: over_flag.load(Ordering::Relaxed), keyboard: false });
        })
        .order(order::INPUT + 10)
        .name("own_ui_iced_capture");
}

//! What an event looks and sounds like: sparks, "+1", the shake and the round banner.

use efeengine_core::prelude::*;
use efeengine_render3d::ShadowCaster;
use efeengine_world_ui::{Anchor2D, Floating2D, Text2D};

use crate::camera;
use crate::look::Look;
use crate::rules::Event;
use crate::session::{Session, play};
use crate::view::{SHAKE, View};

const SPARKS: u32 = 10;
const SPARK_LIFE: f32 = 0.55;
const GRAVITY: f32 = 9.0;
/// The model is tiny from this far up.
const SPARK_SCALE: f32 = 1.8;
const BANNER_SECONDS: f32 = 1.8;

pub struct Spark {
    velocity: Vec3,
    age: f32,
}

fn burst(cx: &mut Ctx<'_>, at: Vec3) {
    let Some(mesh) = cx.resources.get::<Look>().map(|l| l.spark) else { return };
    for i in 0..SPARKS {
        let angle = i as f32 / SPARKS as f32 * std::f32::consts::TAU + at.x;
        let out = 1.4 + (i % 3) as f32 * 0.5;
        let velocity = vec3(angle.cos() * out, 2.2 + (i % 4) as f32 * 0.5, angle.sin() * out);
        cx.world.spawn((mesh, Transform3D::from_position(at), ShadowCaster { enabled: 0 }, Spark { velocity, age: 0.0 }));
    }
}

fn popup(cx: &mut Ctx<'_>, at: Vec3) {
    let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / (cx.window.scale_factor as f32).max(0.01);
    let Some(camera_entity) = cx.resources.get::<View>().map(|v| v.camera) else { return };
    let Ok(t) = cx.world.get::<&Transform3D>(camera_entity).map(|t| *t) else { return };
    let rotation = efeengine_core::glam::Quat::from_array(t.rotation);
    let Some(p) = camera::project(at, Vec3::from_array(t.position), rotation, size) else { return };
    cx.world.spawn((
        Anchor2D::point(vec2(p.x - size.x / 2.0, size.y / 2.0 - p.y)),
        Text2D { text: "+1".into(), size: 24.0, color: [1.0, 0.86, 0.25, 1.0], bold: true },
        Floating2D::new(55.0, 0.8),
    ));
}

/// Show and play what happened in a step, and log it in autoplay.
pub(crate) fn react(cx: &mut Ctx<'_>, events: &[Event]) {
    for &event in events {
        let autoplay = cx.resources.get::<Session>().is_some_and(|s| s.autoplay);
        let log = |line: String| {
            if autoplay {
                global_info(&format!("[coin_dash_3d] {line}"));
            }
        };
        match event {
            Event::Coin { at, score } => {
                log(format!("score {score}"));
                let at = vec3(at.x, 0.7, at.y);
                burst(cx, at);
                popup(cx, at);
                play(cx, |s| s.coin);
            }
            Event::Hit { .. } => {
                log("hit".into());
                if let Some(session) = cx.resources.get_mut::<Session>() {
                    session.shake = SHAKE;
                }
                play(cx, |s| s.hit);
            }
            Event::Round(round) => {
                log(format!("round {round}"));
                if let Some(session) = cx.resources.get_mut::<Session>() {
                    session.banner = Some((round, BANNER_SECONDS));
                }
                play(cx, |s| s.round);
            }
        }
    }
}

/// Age the sparks, the shake and the banner; all stand still while the game does.
pub(crate) fn update(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta();
    let Some(session) = cx.resources.get_mut::<Session>() else { return };
    if !session.playing() {
        return;
    }
    session.shake = (session.shake - dt).max(0.0);
    session.banner = session.banner.map(|(round, left)| (round, left - dt)).filter(|&(_, left)| left > 0.0);
    let mut dead = Vec::new();
    for (entity, t, spark) in &mut cx.world.query::<(Entity, &mut Transform3D, &mut Spark)>() {
        spark.age += dt;
        spark.velocity.y -= GRAVITY * dt;
        t.position = (Vec3::from_array(t.position) + spark.velocity * dt).to_array();
        t.scale = [SPARK_SCALE * (1.0 - spark.age / SPARK_LIFE).max(0.0); 3];
        if spark.age >= SPARK_LIFE {
            dead.push(entity);
        }
    }
    for entity in dead {
        let _ = cx.world.despawn(entity);
    }
}

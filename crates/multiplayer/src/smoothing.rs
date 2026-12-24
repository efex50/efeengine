//! Corrections of the avatar are not shown as jumps: the difference is kept beside the
//! simulation state as an offset that decays to nothing.

use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use std::time::Duration;

use efe_net_protocol::{FieldKind, Schema};
use efeengine_core::engine::components::{Children, GlobalTransform, Transform};
use efeengine_core::glam::vec2;
use efeengine_core::hecs::{Entity, World};

use crate::history::State;
use crate::replication::Replication;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Smoothing {
    /// Time in which half of an offset goes away.
    pub half_life: Duration,
    /// A larger error is shown at once: the distance for a `Transform`'s position, the
    /// difference of any one float field for other components.
    pub snap_distance: f32,
}

impl Default for Smoothing {
    fn default() -> Self {
        Self { half_life: Duration::from_millis(80), snap_distance: 64.0 }
    }
}

/// Below this an offset is dropped.
const NEGLIGIBLE: f32 = 1e-3;

/// The float fields of a value, in field order, as `(offset in the value, is f64)`.
fn floats(schema: &Schema) -> impl Iterator<Item = (usize, bool)> + '_ {
    schema.fields.iter().filter(|f| matches!(f.kind, FieldKind::F32 | FieldKind::F64)).flat_map(|f| {
        let wide = f.kind == FieldKind::F64;
        (0..f.count as usize).map(move |i| (f.offset as usize + i * if wide { 8 } else { 4 }, wide))
    })
}

fn read(value: &[u8], (at, wide): (usize, bool)) -> f64 {
    let (mut four, mut eight) = ([0; 4], [0; 8]);
    if wide {
        eight.copy_from_slice(&value[at..at + 8]);
        f64::from_ne_bytes(eight)
    } else {
        four.copy_from_slice(&value[at..at + 4]);
        f64::from(f32::from_ne_bytes(four))
    }
}

#[derive(Default)]
pub(crate) struct Corrections {
    /// Per schema id, one offset for each float of [`floats`].
    offsets: BTreeMap<u32, Vec<f32>>,
}

impl Corrections {
    /// A correction moved the avatar's predicted state from `before` to `after`.
    pub fn add(&mut self, replication: &Replication, before: &State, after: &State, transform: Option<u32>, snap: f32) {
        for ((schema, old), (_, new)) in before.iter().zip(after) {
            let Some(entry) = replication.entry(*schema).filter(|e| e.mode.smoothed) else { continue };
            let decode = |wire: &Option<Vec<u8>>| entry.schema.decode(wire.as_ref()?, |_| 0).ok();
            let (Some(old), Some(new)) = (decode(old), decode(new)) else {
                self.offsets.remove(schema);
                continue;
            };
            let mut offset = self.offsets.remove(schema).unwrap_or_default();
            offset.resize(floats(&entry.schema).count(), 0.0);
            for (o, field) in offset.iter_mut().zip(floats(&entry.schema)) {
                *o += (read(&old, field) - read(&new, field)) as f32;
            }
            let too_far = if transform == Some(*schema) && offset.len() >= 3 {
                // position, rotation, scale
                offset[2] = (offset[2] + PI).rem_euclid(TAU) - PI;
                offset.truncate(3);
                vec2(offset[0], offset[1]).length() > snap
            } else {
                offset.iter().any(|o| o.abs() > snap)
            };
            if !too_far && offset.iter().all(|o| o.is_finite()) && offset.iter().any(|o| o.abs() > NEGLIGIBLE) {
                self.offsets.insert(*schema, offset);
            }
        }
    }

    pub fn decay(&mut self, dt: f32, half_life: Duration) {
        let half_life = half_life.as_secs_f32();
        let keep = if half_life > 0.0 { 0.5f32.powf(dt / half_life) } else { 0.0 };
        self.offsets.retain(|_, offset| {
            offset.iter_mut().for_each(|o| *o *= keep);
            offset.iter().any(|o| o.abs() > NEGLIGIBLE)
        });
    }

    /// `(x, y, rotation)` left to show for the `Transform` with this schema id.
    pub fn transform(&self, schema: u32) -> Option<[f32; 3]> {
        self.offsets.get(&schema).and_then(|o| Some([*o.first()?, *o.get(1)?, *o.get(2)?]))
    }

    /// Add the offsets to the in-memory `value` of a component.
    pub fn apply(&self, id: u32, schema: &Schema, value: &mut [u8]) {
        let Some(offset) = self.offsets.get(&id) else { return };
        for (&o, field @ (at, wide)) in offset.iter().zip(floats(schema)) {
            let sum = read(value, field) + f64::from(o);
            if wide {
                value[at..at + 8].copy_from_slice(&sum.to_ne_bytes());
            } else {
                value[at..at + 4].copy_from_slice(&(sum as f32).to_ne_bytes());
            }
        }
    }
}

/// Present `e` and its children as if its `Transform` were moved by `[x, y, rotation]`.
pub(crate) fn offset_global(world: &mut World, e: Entity, [x, y, angle]: [f32; 3]) {
    let Ok(local) = world.get::<&Transform>(e).map(|t| *t) else { return };
    let Ok(global) = world.get::<&GlobalTransform>(e).map(|g| g.affine()) else { return };
    let mut shown = local;
    shown.position += vec2(x, y);
    shown.rotation += angle;
    if local.affine().matrix2.determinant() == 0.0 {
        return;
    }
    let by = global * local.affine().inverse() * shown.affine() * global.inverse();
    let mut next = vec![e];
    while let Some(e) = next.pop() {
        if let Ok(mut g) = world.get::<&mut GlobalTransform>(e) {
            g.pre_transform(by);
        }
        if let Ok(children) = world.get::<&Children>(e) {
            next.extend_from_slice(children.entities());
        }
    }
}

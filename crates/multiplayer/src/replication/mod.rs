//! What is replicated: the registry of component codecs, network ids, the server's capture
//! and the client's mirror.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use efe_net_protocol::{FieldKind, FieldSpec, Limits, Schema, Writer, fnv1a64};
use efeengine_core::bytemuck;
use efeengine_core::efevm::{Prim, StructDesc};
use efeengine_core::engine::resources::Resources;
use efeengine_core::engine::types::{ScriptType, TypeRegistry};
use efeengine_core::hecs::Component;

use crate::error::NetError;

pub(crate) mod capture;
pub(crate) mod mirror;
pub(crate) mod view;

/// The network id of a replicated entity, assigned by the server and never reused. The hecs
/// entity id never goes on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetId(pub u64);

/// Marks an entity the server replicates. Entities a client receives carry it too.
#[derive(Debug, Clone, Copy, Default)]
pub struct Replicated;

/// How clients treat a replicated component.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Replicate {
    /// On the client's own avatar, the value is predicted by the simulation function and
    /// corrected by replay.
    pub predicted: bool,
    /// On other entities, the value is shown a little in the past, blended between snapshots.
    pub interpolated: bool,
    /// Corrections of the predicted value are presented as a decaying offset
    /// ([`Smoothing`](crate::Smoothing)); the simulation state itself jumps.
    pub smoothed: bool,
}

impl Replicate {
    pub const LATEST: Self = Self { predicted: false, interpolated: false, smoothed: false };
    pub const PREDICTED: Self = Self { predicted: true, ..Self::LATEST };
    pub const INTERPOLATED: Self = Self { interpolated: true, ..Self::LATEST };

    pub fn predicted(self) -> Self {
        Self { predicted: true, ..self }
    }

    pub fn interpolated(self) -> Self {
        Self { interpolated: true, ..self }
    }

    /// Predicted, with smoothed corrections.
    pub fn smoothed(self) -> Self {
        Self { predicted: true, smoothed: true, ..self }
    }
}

/// Type-erased blend function operating on wire bytes of a replicated component.
pub(crate) type Interpolator = Arc<dyn Fn(&Schema, &[u8], &[u8], f32) -> Vec<u8> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Entry {
    /// The type registry id, stable across processes (a hash of the name).
    pub id: u32,
    pub schema: Schema,
    pub mode: Replicate,
    pub interpolator: Option<Interpolator>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("id", &self.id)
            .field("schema", &self.schema)
            .field("mode", &self.mode)
            .field("interpolator", &self.interpolator.is_some())
            .finish()
    }
}

impl Entry {
    /// Blend two wire values using the registered typed interpolator, or fall back to
    /// [`Schema::lerp`].
    pub(crate) fn interpolate(&self, a: &[u8], b: &[u8], t: f32) -> Vec<u8> {
        match &self.interpolator {
            Some(f) => f(&self.schema, a, b, t),
            None => self.schema.lerp(a, b, t),
        }
    }
}

type Save = Box<dyn Fn(&Resources) -> Option<Box<dyn Any + Send + Sync>> + Send + Sync>;
type Restore = Box<dyn Fn(&mut Resources, Option<&(dyn Any + Send + Sync)>) + Send + Sync>;

/// The replicated component types and predicted resources of one engine.
#[derive(Default)]
pub struct Replication {
    pub(crate) entries: Vec<Entry>,
    pub(crate) resources: Vec<(Save, Restore)>,
}

impl Replication {
    pub(crate) fn entry(&self, id: u32) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub(crate) fn add(&mut self, id: u32, desc: &StructDesc, mode: Replicate) -> Result<(), String> {
        let schema = schema_of(desc)?;
        let limits = Limits::default();
        if schema.wire_len() > limits.max_component_len {
            return Err(format!("{}: {} bytes on the wire, the limit is {}", desc.name, schema.wire_len(), limits.max_component_len));
        }
        if self.entries.len() >= limits.max_components && self.entry(id).is_none() {
            return Err(format!("more than {} replicated component types", limits.max_components));
        }
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(e) => e.mode = mode,
            None => {
                self.entries.push(Entry { id, schema, mode, interpolator: None });
                // the same order on both sides, whatever the registration order
                self.entries.sort_by_key(|e| e.id);
            }
        }
        Ok(())
    }

    /// Register a custom interpolation function for a replicated component `T`.
    ///
    /// The function receives the earlier sample `a`, the later sample `b`, and a finite blend
    /// factor `t` in `0.0..=1.0`, and returns the value to show. To snap on a teleport or
    /// respawn (for example when a discontinuity counter or distance threshold changes),
    /// inspect `a` and `b` and return `b`.
    ///
    /// Entity fields carry wire network ids while interpolating and are mapped back to local
    /// entities when written. If `interpolate` produces invalid wire data (such as a non-finite
    /// float), the later sample `b` is used instead.
    ///
    /// Call this after [`NetAppExt::replicate`](crate::NetAppExt::replicate). It affects only
    /// local presentation and does not change [`schema_hash`](Self::schema_hash).
    pub fn set_interpolator<T>(&mut self, interpolate: fn(T, T, f32) -> T) -> Result<(), NetError>
    where
        T: Component + ScriptType + Copy,
    {
        let id = TypeRegistry::id_of_name(T::NAME);
        let mut layout = T::layout();
        layout.name = T::NAME.to_string();
        let expected = schema_of(&layout).map_err(NetError::Schema)?;
        let entry = self.entries.iter_mut().find(|e| e.id == id).ok_or_else(|| NetError::Schema(format!("{}: not replicated", T::NAME)))?;
        if entry.schema.name != T::NAME || entry.schema != expected {
            return Err(NetError::Schema(format!("{}: schema does not match registered component", T::NAME)));
        }
        let erased: Interpolator = Arc::new(move |schema, a, b, t| {
            let Ok(raw_a) = schema.decode(a, |id| id) else { return b.to_vec() };
            let Ok(raw_b) = schema.decode(b, |id| id) else { return b.to_vec() };
            if raw_a.len() != std::mem::size_of::<T>() || raw_b.len() != std::mem::size_of::<T>() {
                return b.to_vec();
            }
            let va: T = bytemuck::pod_read_unaligned(&raw_a);
            let vb: T = bytemuck::pod_read_unaligned(&raw_b);
            let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 1.0 };
            let out = interpolate(va, vb, t);
            let Ok(encoded) = schema.encode(bytemuck::bytes_of(&out), |bits| bits) else { return b.to_vec() };
            if schema.decode(&encoded, |id| id).is_ok() { encoded } else { b.to_vec() }
        });
        entry.interpolator = Some(erased);
        Ok(())
    }

    /// Both peers must agree on this to talk: names, fields and whether each replicated type is
    /// predicted. Interpolation, smoothing and custom interpolators are local to each client.
    pub fn schema_hash(&self) -> u64 {
        let mut w = Writer::new();
        for e in &self.entries {
            w.u32(e.id);
            w.bool(e.mode.predicted);
            e.schema.describe(&mut w);
        }
        fnv1a64(&w.buf)
    }
}

/// The wire schema of a registered type, from the registry's field descriptions.
fn schema_of(desc: &StructDesc) -> Result<Schema, String> {
    let fields = desc
        .fields
        .iter()
        .map(|f| {
            let kind = match f.ty {
                Prim::U8 => FieldKind::U8,
                Prim::I8 => FieldKind::I8,
                Prim::U16 => FieldKind::U16,
                Prim::I16 => FieldKind::I16,
                Prim::U32 => FieldKind::U32,
                Prim::I32 => FieldKind::I32,
                Prim::U64 => FieldKind::U64,
                Prim::I64 => FieldKind::I64,
                Prim::F32 => FieldKind::F32,
                Prim::F64 => FieldKind::F64,
                Prim::Bool => FieldKind::Bool,
                Prim::Entity => FieldKind::Entity,
            };
            FieldSpec { name: f.name.clone(), kind, count: f.count, offset: f.offset }
        })
        .collect();
    Schema::new(desc.name.clone(), desc.size as usize, fields).map_err(|e| format!("{}: {e}", desc.name))
}

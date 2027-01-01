use std::collections::{BTreeMap, VecDeque};

use efeengine_core::hecs::Entity;
use efeengine_platform::time::Instant;

use super::error::{AdapterError, SkipReason};
use super::filter::SourceSelection;
use crate::bake::BakeBudget;

/// Capture and conversion limits. Vertices count every emitted reference, even shared vertices.
#[derive(Clone, Copy, Debug)]
pub struct AdapterLimits {
    /// Maximum candidates inspected, including excluded colliders.
    pub max_colliders: usize,
    /// Maximum emitted vertex references.
    pub max_vertices: usize,
    /// Maximum emitted triangles.
    pub max_triangles: usize,
    /// Maximum subdivision count along any curved axis, capped at 4096.
    pub max_curve_segments: usize,
    /// Maximum conversion work units.
    pub max_work: usize,
}

impl Default for AdapterLimits {
    fn default() -> Self {
        Self { max_colliders: 65_536, max_vertices: 3_000_000, max_triangles: 1_000_000, max_curve_segments: 256, max_work: 4_000_000 }
    }
}

/// Diagnostics from a complete extraction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceReport {
    /// Number of sources that contributed records.
    pub used: usize,
    /// Sources that did not contribute, with the reason for each.
    pub skipped: Vec<(Entity, SkipReason)>,
}

/// Geometry collected from one immutable capture.
#[derive(Clone, Debug, PartialEq)]
pub struct Gathered<T> {
    /// Canonically ordered records ready for a bake input.
    pub geometry: Vec<T>,
    /// Adapter content hash. The baker also hashes its settings and authored input.
    pub input_hash: [u8; 32],
    /// Selection and validation diagnostics.
    pub report: SourceReport,
}

/// Tracks changes to the content of successful captures for rebake decisions.
#[derive(Clone, Debug, Default)]
pub struct SourceTracker {
    hash: Option<[u8; 32]>,
    revision: u64,
}

impl SourceTracker {
    /// Observe a completed extraction. Returns the current revision and whether it changed.
    pub fn observe(&mut self, input_hash: [u8; 32]) -> (u64, bool) {
        let changed = self.hash != Some(input_hash);
        if changed {
            self.hash = Some(input_hash);
            self.revision = self.revision.saturating_add(1);
        }
        (self.revision, changed)
    }

    /// Latest observed revision, or zero before the first complete collection.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

#[derive(Clone, Copy)]
pub(super) struct Origin {
    pub entity: Option<Entity>,
    pub selection: SourceSelection,
    pub shape: &'static str,
}

impl Origin {
    pub fn error(self, reason: SkipReason) -> AdapterError {
        AdapterError::Source { entity: self.entity, shape: self.shape, reason }
    }

    pub fn limit(self, limit: &'static str, max: usize, found: usize) -> AdapterError {
        AdapterError::Limit { entity: self.entity, shape: self.shape, limit, max, found }
    }
}

pub(super) trait Source<T>: Send {
    fn next(&mut self) -> Result<Next<T>, AdapterError>;
}

pub(super) trait Record {
    fn set_source_id(&mut self, id: u64);
}

pub(super) enum Next<T> {
    Record(T, [u8; 32], usize, bool),
    Pending,
    Done,
}

type Key = [u8; 32];

struct Candidate<T> {
    origin: Origin,
    source: Box<dyn Source<T>>,
    hash: blake3::Hasher,
    staged: VecDeque<(Key, T)>,
    id: Option<u64>,
}

/// A captured source that can be converted and hashed in bounded steps.
///
/// Capture copies transforms and shares immutable shape or model data. Use
/// [`Self::step_checked`] across live frames and drop the job to cancel it.
pub struct GatherJob<T> {
    limits: AdapterLimits,
    sources: VecDeque<Candidate<T>>,
    snapshot: BTreeMap<Key, usize>,
    domain: Key,
    retained: Vec<Box<dyn Send>>,
    inspected: usize,
    work: usize,
    vertices: usize,
    triangles: usize,
    ordered: BTreeMap<(u64, Key), Vec<T>>,
    output: Vec<T>,
    hash: blake3::Hasher,
    report: SourceReport,
    ended: bool,
    assign_id: fn(&mut T, u64),
}

impl<T> GatherJob<T> {
    pub(super) fn new(limits: AdapterLimits, domain: &[u8]) -> Self
    where
        T: Record,
    {
        let mut hash = blake3::Hasher::new();
        hash.update(domain);
        Self {
            limits,
            sources: VecDeque::new(),
            snapshot: BTreeMap::new(),
            domain: *hash.finalize().as_bytes(),
            retained: Vec::new(),
            inspected: 0,
            work: 0,
            vertices: 0,
            triangles: 0,
            ordered: BTreeMap::new(),
            output: Vec::new(),
            hash,
            report: SourceReport::default(),
            ended: false,
            assign_id: T::set_source_id,
        }
    }

    pub(super) fn inspect(&mut self, origin: Origin) -> Result<(), AdapterError> {
        self.inspected = self.inspected.saturating_add(1);
        check_limit(origin, "candidates", self.limits.max_colliders, self.inspected)
    }

    pub(super) fn skip(&mut self, origin: Origin, reason: SkipReason) -> Result<(), AdapterError> {
        if origin.selection.required && reason != SkipReason::Filtered {
            return Err(origin.error(reason));
        }
        if let Some(entity) = origin.entity {
            self.report.skipped.push((entity, reason));
        } else if reason != SkipReason::Filtered && reason != SkipReason::Disabled {
            return Err(origin.error(reason));
        }
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        origin: Origin,
        mut metadata: blake3::Hasher,
        address: usize,
        retain: impl Send + 'static,
        source: impl Source<T> + 'static,
    ) -> Result<(), AdapterError> {
        if origin.selection.area >= 32 {
            return self.skip(origin, SkipReason::Invalid("area is outside 0..32"));
        }
        metadata.update(&[origin.selection.area, u8::from(origin.selection.stable_id.is_some())]);
        metadata.update(&origin.selection.stable_id.unwrap_or_default().to_le_bytes());
        // Local snapshot validation alone uses addresses and entities. Retain the allocation so
        // an allocator cannot reuse its address during the lifetime of this job.
        let mut token = metadata.clone();
        token.update(&address.to_le_bytes());
        token.update(&origin.entity.map_or(0, efeengine_core::ecs::entity_to_bits).to_le_bytes());
        token.update(&[u8::from(origin.selection.required)]);
        *self.snapshot.entry(*token.finalize().as_bytes()).or_default() += 1;
        self.retained.push(Box::new(retain));
        self.sources.push_back(Candidate { origin, source: Box::new(source), hash: metadata, staged: VecDeque::new(), id: None });
        Ok(())
    }

    /// Convert up to the work or time allowance from the captured snapshot.
    ///
    /// Use this for frozen input. Use `step_checked` for live worlds.
    pub fn step(&mut self, budget: BakeBudget) -> Result<Option<Gathered<T>>, AdapterError> {
        if self.ended {
            return Err(AdapterError::Ended);
        }
        let result = self.advance(budget);
        self.ended = !matches!(result, Ok(None));
        result
    }

    /// Compare with a fresh capture of the same selection and settings, then convert a batch.
    /// Only the source descriptors of the fresh capture are inspected.
    pub fn step_checked(&mut self, budget: BakeBudget, current: &Self) -> Result<Option<Gathered<T>>, AdapterError> {
        if self.ended {
            return Err(AdapterError::Ended);
        }
        if self.snapshot != current.snapshot || self.domain != current.domain {
            self.ended = true;
            return Err(AdapterError::Changed);
        }
        self.step(budget)
    }

    fn advance(&mut self, budget: BakeBudget) -> Result<Option<Gathered<T>>, AdapterError> {
        let deadline = budget.deadline();
        for _ in 0..budget.max_work {
            if deadline.is_some_and(|end| Instant::now() >= end) {
                break;
            }
            if let Some(mut candidate) = self.sources.pop_front() {
                if self.convert(&mut candidate)? {
                    self.sources.push_front(candidate);
                }
            } else if let Some(mut entry) = self.ordered.first_entry() {
                if let Some(record) = entry.get_mut().pop() {
                    self.hash.update(&entry.key().0.to_le_bytes());
                    self.hash.update(&entry.key().1);
                    self.output.push(record);
                }
                if entry.get().is_empty() {
                    entry.remove();
                }
            } else {
                self.report.skipped.sort_by_key(|(entity, _)| efeengine_core::ecs::entity_to_bits(*entity));
                return Ok(Some(Gathered {
                    geometry: std::mem::take(&mut self.output),
                    input_hash: *self.hash.finalize().as_bytes(),
                    report: std::mem::take(&mut self.report),
                }));
            }
        }
        Ok(None)
    }

    fn convert(&mut self, candidate: &mut Candidate<T>) -> Result<bool, AdapterError> {
        if let Some(id) = candidate.id {
            if let Some((key, mut record)) = candidate.staged.pop_front() {
                (self.assign_id)(&mut record, id);
                let mut key_with_source = candidate.hash.clone();
                key_with_source.update(&key);
                self.ordered.entry((id, *key_with_source.finalize().as_bytes())).or_default().push(record);
                return Ok(true);
            }
            return Ok(false);
        }
        let origin = candidate.origin;
        self.work = self.work.saturating_add(1);
        check_limit(origin, "conversion work", self.limits.max_work, self.work)?;
        match candidate.source.next() {
            Ok(Next::Pending) => Ok(true),
            Ok(Next::Record(record, key, vertices, triangle)) => {
                self.vertices = self.vertices.saturating_add(vertices);
                self.triangles = self.triangles.saturating_add(usize::from(triangle));
                check_limit(origin, "vertices", self.limits.max_vertices, self.vertices)?;
                check_limit(origin, "triangles", self.limits.max_triangles, self.triangles)?;
                candidate.hash.update(&key);
                candidate.staged.push_back((key, record));
                Ok(true)
            }
            Ok(Next::Done) if candidate.staged.is_empty() => {
                self.skip(origin, SkipReason::Invalid("source has no usable geometry"))?;
                Ok(false)
            }
            Ok(Next::Done) => {
                let hash = candidate.hash.finalize();
                let mut id = [0; 8];
                id.copy_from_slice(&hash.as_bytes()[..8]);
                candidate.id = Some(origin.selection.stable_id.unwrap_or_else(|| u64::from_le_bytes(id)));
                self.report.used += 1;
                Ok(true)
            }
            Err(AdapterError::Source { reason, .. }) if !origin.selection.required && origin.entity.is_some() => {
                self.skip(origin, reason)?;
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    /// Finish in one call, subject to the configured resource limits.
    pub fn finish(mut self) -> Result<Gathered<T>, AdapterError> {
        self.step(BakeBudget::unlimited())?.ok_or(AdapterError::Ended)
    }
}

pub(super) fn check_limit(origin: Origin, limit: &'static str, max: usize, found: usize) -> Result<(), AdapterError> {
    if found > max { Err(origin.limit(limit, max, found)) } else { Ok(()) }
}

pub(super) fn hash_point<const N: usize>(hash: &mut blake3::Hasher, point: [f32; N]) {
    for coord in canonical_zero(point) {
        hash.update(&coord.to_le_bytes());
    }
}

pub(super) fn canonical_zero<const N: usize>(p: [f32; N]) -> [f32; N] {
    p.map(|v| if v == 0.0 { 0.0 } else { v })
}

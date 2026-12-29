//! Which lights get the slots of the view uniform.

use efeengine_core::glam::Vec3;

use crate::contract::{ExtractedLight, LightGpu, LightKind, MAX_LIGHTS};

#[derive(Clone, Copy, Debug)]
struct Candidate {
    point: bool,
    /// Contribution at the eye, then the same without the range cutoff (so that lights which do
    /// not reach the eye are still ordered by strength and nearness).
    score: [f32; 2],
    entity: u32,
    at: u32,
}

#[derive(Debug, Default)]
pub(super) struct Ranked(Vec<Candidate>);

impl Ranked {
    /// Directional lights by entity id, then point lights by estimated contribution at `eye`,
    /// ties by entity id. Returns `(selected, dropped)`.
    pub(super) fn select(&mut self, lights: &[ExtractedLight], eye: Vec3, out: &mut [LightGpu; MAX_LIGHTS]) -> (u32, u32) {
        self.0.clear();
        self.0.extend(lights.iter().enumerate().map(|(at, light)| {
            let (point, score) = match light.kind {
                LightKind::Directional { .. } => (false, [0.0; 2]),
                LightKind::Point { position, range } => (true, contribution(light, Vec3::from_array(position), range, eye)),
            };
            Candidate { point, score, entity: light.entity.id(), at: at as u32 }
        }));
        self.0.sort_unstable_by(|a, b| {
            a.point
                .cmp(&b.point)
                .then_with(|| b.score[0].total_cmp(&a.score[0]))
                .then_with(|| b.score[1].total_cmp(&a.score[1]))
                .then_with(|| (a.entity, a.at).cmp(&(b.entity, b.at)))
        });
        let selected = self.0.len().min(MAX_LIGHTS);
        for (slot, candidate) in out.iter_mut().zip(&self.0) {
            *slot = gpu(&lights[candidate.at as usize]);
        }
        (selected as u32, (self.0.len() - selected) as u32)
    }

    /// `(slot, index_in_lights)` for the lights selected by the most recent [`Self::select`],
    /// in slot order (directionals by entity id, then points by eye contribution).
    #[cfg(feature = "shadows")]
    pub(super) fn selected_indices(&self, selected: u32) -> impl Iterator<Item = (u32, usize)> + '_ {
        self.0[..selected as usize].iter().enumerate().map(|(slot, c)| (slot as u32, c.at as usize))
    }
}

fn contribution(light: &ExtractedLight, position: Vec3, range: f32, eye: Vec3) -> [f32; 2] {
    let d2 = position.distance_squared(eye).max(1e-4);
    let [r, g, b] = light.color;
    let unbounded = light.intensity * (0.2126 * r + 0.7152 * g + 0.0722 * b) / d2;
    let window = (1.0 - (d2 / (range * range)).powi(2)).max(0.0);
    [unbounded * window * window, unbounded]
}

fn gpu(light: &ExtractedLight) -> LightGpu {
    let [r, g, b] = light.color;
    let color_intensity = [r, g, b, light.intensity];
    match light.kind {
        LightKind::Directional { direction: [x, y, z] } => {
            LightGpu { position_kind: [0.0; 4], direction_range: [x, y, z, 0.0], color_intensity }
        }
        LightKind::Point { position: [x, y, z], range } => {
            LightGpu { position_kind: [x, y, z, 1.0], direction_range: [0.0, 0.0, 0.0, range], color_intensity }
        }
    }
}

//! Army movement orders (land marches and overseas sea transports) and safe arrival/fallback.

use std::collections::VecDeque;

use crate::view::NO_COUNTRY;
use crate::world::WorldState;

use super::geo::MapGeo;

/// An army currently marching along a land border or sailing between two coastal provinces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmyMove {
    pub id: u64,
    pub country: u16,
    pub from: u16,
    pub to: u16,
    pub troops: u32,
    pub days_left: u16,
    pub total_days: u16,
    pub is_sea: bool,
}

/// Counts total troops currently in transit per country.
pub fn moving_troops_per_country(moves: &[ArmyMove], country_count: usize) -> Vec<u64> {
    let mut out = vec![0u64; country_count];
    for m in moves {
        if (m.country as usize) < country_count {
            out[m.country as usize] += u64::from(m.troops);
        }
    }
    out
}

/// Finds the nearest province controlled by `country` starting from `start` via land/sea BFS
/// (bounded to avoid scanning the whole map for a stranded army).
pub fn nearest_controlled(world: &WorldState, geo: &MapGeo, start: u16, country: u16) -> Option<u16> {
    if world.controller(start) == Some(country) {
        return Some(start);
    }
    let n = world.map().provinces.len();
    if (start as usize) >= n {
        return None;
    }
    let mut visited = vec![false; n];
    visited[start as usize] = true;
    let mut queue = VecDeque::new();
    queue.push_back(start);
    let mut checks = 0usize;

    while let Some(u) = queue.pop_front() {
        checks += 1;
        if checks > 256 {
            break;
        }
        for &(nb, _) in &geo.land_edges[u as usize] {
            if !visited[nb as usize] {
                if world.controller(nb) == Some(country) {
                    return Some(nb);
                }
                visited[nb as usize] = true;
                queue.push_back(nb);
            }
        }
        for &(nb, _) in &geo.sea_edges[u as usize] {
            if !visited[nb as usize] {
                if world.controller(nb) == Some(country) {
                    return Some(nb);
                }
                visited[nb as usize] = true;
                queue.push_back(nb);
            }
        }
    }
    // Fallback: any province still controlled by `country`.
    let owners = world.owners();
    let occupiers = world.occupiers();
    for i in 0..n {
        let ctrl = if occupiers[i] == NO_COUNTRY { owners[i] } else { occupiers[i] };
        if ctrl == country {
            return Some(i as u16);
        }
    }
    None
}

/// Returns stranded troops to `origin` if still controlled, else the nearest controlled province,
/// else refunds them to `manpower`.
pub fn return_or_refund(world: &WorldState, geo: &MapGeo, troops: &mut [u32], manpower: &mut u64, country: u16, origin: u16, amount: u32) {
    if amount == 0 {
        return;
    }
    if let Some(dest) = nearest_controlled(world, geo, origin, country) {
        troops[dest as usize] = troops[dest as usize].saturating_add(amount);
    } else {
        *manpower = manpower.saturating_add(u64::from(amount).saturating_mul(super::economy::MANPOWER_SCALE));
    }
}

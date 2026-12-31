//! Authentic CS 1.6 `de_dust2` geometry mapped directly from `Dust_II_radar.png`:
//! - South (+Z): Elevated T-Spawn terrace, narrow center Suicide sniper alley, T-Plat -> B-Tunnels, Outside Long
//! - East (+X): Enclosed Long Doors house (2 openings), sunken Pit, A-Long straightaway + Blue Car, A-Ramp -> Bombsite A + Goose
//! - Center: Top Mid, Xbox + Catwalk stairs -> elevated A-Short bridge OVER CT-Spawn! Mid Double Doors -> CT Mid
//! - North-Center: CT-Spawn running underneath the A-Short bridge (connecting Mid/B to A-Ramp!)
//! - West (-X): Lower Tunnels branching off Mid -> Upper Tunnels (ceiling rafters + lamps) -> Bombsite B (Back Plat, Car, Big Box, B-Doors, B-Window)
//! Plus staggered desert skyline, domes, minaret, arches, cornices, recessed windows, and tunnel lanterns.

use std::f32::consts::PI;

use efeengine_core::prelude::*;

use super::{
    AabbZone, ActiveMap, DecorBox, MapBox, MapLight, MapMat, Waypoint, WaypointZone, add_arch_z,
    add_dome, add_hanging_lamp, add_ramp_x, add_ramp_z, add_window_x, add_window_z, link_waypoints,
};
use crate::protocol::MAP_DUST2;

pub fn build() -> ActiveMap {
    let mut b: Vec<MapBox> = Vec::with_capacity(220);
    let mut d: Vec<DecorBox> = Vec::with_capacity(260);
    let mut lights: Vec<MapLight> = Vec::with_capacity(12);

    let wall = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::solid(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::DustWall));
    };
    let floor = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::solid(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::DustGround));
    };
    let crate_box = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::wallbang(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::CrateWood));
    };
    let door = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::wallbang(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::DustDoor));
    };
    let dec = |d: &mut Vec<DecorBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32, mat: MapMat| {
        d.push(DecorBox::new(vec3(x0, y0, z0), vec3(x1, y1, z1), mat));
    };

    // ==================== MAIN BASE GROUND (X: -38..38, Z: -38..38) ====================
    // Ground floor slab at y = 0.0 (CT-Spawn, CT-Mid, Lower Mid, A-Long, B-Site)
    // Leave Pit recess open on far SE (+X = 28..37, +Z = 7..16)
    floor(&mut b, -40.0, -2.0, -40.0, 28.0, 0.0, 40.0);
    floor(&mut b, 28.0, -2.0, -40.0, 40.0, 0.0, 7.0);
    floor(&mut b, 28.0, -2.0, 16.0, 40.0, 0.0, 40.0);
    // Sunken A-Long Pit floor at y = -1.2 + ramp climbing north onto A-Long!
    floor(&mut b, 28.0, -2.2, 7.0, 38.0, -1.2, 16.0);
    add_ramp_z(&mut b, 28.5, 36.5, 7.0, 11.5, 0.0, -1.2, MapMat::DustGround);

    // Outer perimeter walls (8m tall + DustTrim cornice caps)
    wall(&mut b, -40.0, -2.0, -40.0, 40.0, 8.2, -38.0); // North
    wall(&mut b, -40.0, -2.0, 38.0, 40.0, 8.2, 40.0);   // South
    wall(&mut b, -40.0, -2.0, -38.0, -38.0, 8.2, 38.0); // West
    wall(&mut b, 38.0, -2.0, -38.0, 40.0, 8.2, 38.0);   // East

    dec(&mut d, -38.5, 7.8, -38.5, 38.5, 8.5, -37.5, MapMat::DustTrim);
    dec(&mut d, -38.5, 7.8, 37.5, 38.5, 8.5, 38.5, MapMat::DustTrim);
    dec(&mut d, -38.5, 7.8, -38.0, -37.5, 8.5, 38.0, MapMat::DustTrim);
    dec(&mut d, 37.5, 7.8, -38.0, 38.5, 8.5, 38.0, MapMat::DustTrim);

    // ==================== 1. T-SPAWN & SUICIDE ALLEY (South: +Z = 18..38) ====================
    // Elevated T-Spawn terrace (y = 2.4) spanning X = -38..+22, Z = 30..38
    floor(&mut b, -38.0, 0.0, 30.0, 22.0, 2.4, 38.0);
    // Ramp west from T-Spawn down toward Outside B / T-Plat (Z = 22..30, X = -37..-27)
    add_ramp_z(&mut b, -37.0, -27.0, 21.0, 30.0, 0.0, 2.4, MapMat::DustGround);
    // Ramp east from T-Spawn down toward Outside Long (X = 12..22, Z = 22..30)
    add_ramp_z(&mut b, 12.0, 22.0, 22.0, 30.0, 0.0, 2.4, MapMat::DustGround);
    // T-Spawn Mid sniper ledge & Suicide ramp down straight toward Mid Doors (X = -5.5..-1.5, Z = 17..30)
    add_ramp_z(&mut b, -5.5, -1.5, 17.0, 30.0, 0.0, 2.4, MapMat::DustGround);

    // Two solid building blocks framing the narrow Suicide sniper alley (matches radar!)
    // West Suicide block (separates Suicide from T-Plat yard)
    wall(&mut b, -18.0, 0.0, 17.5, -5.5, 7.0, 30.0);
    dec(&mut d, -18.2, 6.7, 17.3, -5.3, 7.3, 30.2, MapMat::DustTrim);
    add_window_z(&mut d, -11.5, 4.2, 30.05, 2.2, 1.8, MapMat::DustTrim);
    // East Suicide / Top-Mid island block (separates Suicide from Outside Long — iconic radar island!)
    wall(&mut b, -1.5, 0.0, 17.5, 9.5, 7.0, 28.0);
    dec(&mut d, -1.7, 6.7, 17.3, 9.7, 7.3, 28.2, MapMat::TerracottaRoof);
    add_window_z(&mut d, 4.0, 4.2, 28.05, 2.0, 1.7, MapMat::DustTrim);
    // T-Spawn terracotta shade awning & barrels
    dec(&mut d, -16.0, 5.6, 35.0, 10.0, 6.0, 38.2, MapMat::TerracottaRoof);
    crate_box(&mut b, -22.0, 2.4, 32.0, -19.8, 4.0, 34.2);
    dec(&mut d, -19.4, 2.4, 32.2, -18.65, 3.55, 32.95, MapMat::BarrelRed);

    // ==================== 2. OUTSIDE LONG, LONG DOORS HOUSE & A-LONG (East: +X = 10..38) ====================
    // Filler solid block sealing SE dead zone behind Outside Long & Pit (matches radar dark right-bottom corner)
    wall(&mut b, 24.0, 0.0, 16.0, 38.0, 7.5, 38.0);
    dec(&mut d, 23.8, 7.2, 15.8, 38.2, 7.8, 38.2, MapMat::DustTrim);
    // Classic yellow/tan car parked in Outside Long (seen right on radar!)
    b.push(MapBox::solid(vec3(19.0, 0.0, 17.0), vec3(22.2, 1.25, 21.2), MapMat::HazardYellow));
    dec(&mut d, 19.4, 1.25, 17.9, 21.8, 1.95, 20.3, MapMat::HazardYellow);
    dec(&mut d, 19.35, 1.32, 18.1, 21.85, 1.85, 20.1, MapMat::WindowDark);

    // Solid central building mass separating Mid/Catwalk from Long House & A-Long (matches radar!)
    wall(&mut b, 6.5, 0.0, -10.0, 16.5, 7.2, 9.5);
    dec(&mut d, 6.3, 6.9, -10.2, 16.7, 7.5, 9.7, MapMat::DustTrim);
    add_window_x(&mut d, 6.45, 4.4, -4.0, 2.0, 1.6, MapMat::DustTrim);
    add_window_x(&mut d, 6.45, 4.4, 3.5, 2.0, 1.6, MapMat::DustTrim);

    // Enclosed LONG DOORS HOUSE ("Bedroom", X = 16.5..24.5, Z = 4.0..15.0) with roof & two offset doorways!
    // South wall (Z = 14.0..15.2) with entry opening X = 17.5..21.2
    wall(&mut b, 16.5, 0.0, 14.0, 17.5, 6.0, 15.2);
    wall(&mut b, 21.2, 0.0, 14.0, 24.5, 6.0, 15.2);
    wall(&mut b, 17.5, 3.5, 14.0, 21.2, 6.0, 15.2);
    add_arch_z(&mut d, 17.5, 21.2, 14.6, 3.5, MapMat::DustTrim);
    // East wall of Long House (X = 23.3..24.5) with iconic Long Double Doors exit at Z = 5.0..9.6!
    wall(&mut b, 23.3, 0.0, 9.6, 24.5, 6.0, 14.0);
    wall(&mut b, 23.3, 3.5, 5.0, 24.5, 6.0, 9.6);
    door(&mut b, 23.7, 0.0, 5.0, 24.15, 3.4, 6.6);
    door(&mut b, 23.7, 0.0, 8.0, 24.15, 3.4, 9.6);
    // North wall of Long House (Z = 3.8..5.0)
    wall(&mut b, 16.5, 0.0, 3.8, 24.5, 6.0, 5.0);
    // Roof over Long Doors house + warm interior lamp!
    wall(&mut b, 16.5, 4.6, 4.0, 24.5, 5.4, 15.0);
    dec(&mut d, 16.3, 5.4, 3.8, 24.7, 6.0, 15.2, MapMat::TerracottaRoof);
    add_hanging_lamp(&mut d, &mut lights, vec3(20.2, 4.1, 9.5), 4.6, [1.0, 0.80, 0.48], 22.0, 12.0);

    // Solid building block between A-Long & CT-Spawn/A-Short (matches radar big dark square east of CT!)
    wall(&mut b, 15.5, 0.0, -21.0, 25.5, 7.2, -5.0);
    dec(&mut d, 15.3, 6.9, -21.2, 25.7, 7.5, -4.8, MapMat::DustTrim);
    add_window_x(&mut d, 25.55, 4.6, -13.0, 2.2, 1.8, MapMat::DustTrim);

    // A-Long props: Blue Car parked on right side of Long + Long corner crates
    b.push(MapBox::solid(vec3(33.5, 0.0, -17.0), vec3(37.2, 1.35, -12.5), MapMat::VehicleBlue));
    dec(&mut d, 34.1, 1.35, -16.2, 36.6, 2.05, -13.3, MapMat::VehicleBlue);
    dec(&mut d, 34.05, 1.42, -16.1, 36.65, 1.95, -13.4, MapMat::WindowDark);
    crate_box(&mut b, 25.6, 0.0, -4.5, 28.0, 1.8, -2.0);
    crate_box(&mut b, 34.5, 0.0, -1.0, 37.2, 1.75, 1.5);
    dec(&mut d, 34.8, 0.0, 2.0, 35.55, 1.15, 2.75, MapMat::BarrelRed);

    // ==================== 3. BOMBSITE A, A-RAMP, GOOSE & A-SHORT BRIDGE (NE) ====================
    // Bombsite A elevated platform (X = 14..32, Z = -36..-23, y = 2.6) + Goose back corner (X = 28..37, Z = -38..-29)
    floor(&mut b, 14.0, 0.0, -37.0, 32.0, 2.6, -24.0);
    floor(&mut b, 28.0, 0.0, -38.0, 38.0, 2.6, -28.0);
    // A-Ramp climbing up from A-Long (X = 28..37, Z = -28..-19)
    add_ramp_z(&mut b, 28.0, 37.5, -28.0, -19.0, 2.6, 0.0, MapMat::DustGround);
    // Red Bombsite A plant zone pad (top-right red square on radar!)
    b.push(MapBox::solid(vec3(21.5, 2.58, -33.5), vec3(29.0, 2.64, -26.0), MapMat::SiteMarkerA));
    // Default A-Site crates (plant cover + Ninja pocket) & Goose wall banner
    crate_box(&mut b, 23.0, 2.6, -30.8, 25.4, 4.5, -28.4);
    crate_box(&mut b, 25.4, 2.6, -30.5, 27.2, 3.9, -28.8);
    crate_box(&mut b, 32.5, 2.6, -37.0, 35.2, 4.4, -34.2);
    dec(&mut d, 37.3, 4.0, -34.0, 37.9, 6.0, -29.5, MapMat::SiteMarkerA);

    // ICONIC A-SHORT BRIDGE SPANNING OVER CT-SPAWN! (y = 2.6..3.1, clearance 2.6m underneath for CT-Spawn!)
    floor(&mut b, 5.0, 2.6, -29.5, 14.0, 3.1, -24.0);
    // Parapet walls on A-Short bridge so players don't fall off unless jumping into CT-Spawn
    wall(&mut b, 5.0, 3.1, -24.4, 14.0, 4.15, -23.9);
    dec(&mut d, 4.9, 4.1, -24.5, 14.1, 4.32, -23.8, MapMat::DustTrim);
    // Short stairs connecting A-Short bridge (y=3.1) down to A-Site plateau (y=2.6)
    add_ramp_x(&mut b, 13.0, 15.5, -29.5, -24.4, 3.1, 2.6, MapMat::DustGround);
    // Ramp from CT-Spawn up North-East onto A-Site (CT A-Ramp, X = 13.5..21.0, Z = -24..-20)
    add_ramp_x(&mut b, 13.5, 20.5, -24.0, -20.5, 0.0, 2.6, MapMat::DustGround);

    // CATWALK running South from A-Short bridge (X = 1.5..6.5, Z = -24..-10, elevated y = 2.6)
    floor(&mut b, 1.5, 0.0, -24.0, 6.5, 2.6, -9.5);
    wall(&mut b, 1.3, 2.6, -23.5, 1.8, 3.65, -9.5); // Catwalk crouch railing
    dec(&mut d, 1.2, 3.6, -23.6, 1.9, 3.8, -9.4, MapMat::DustTrim);
    // Catwalk stairs down South into Top Mid / Xbox (X = 1.5..6.5, Z = -9.5..-1.5)
    add_ramp_z(&mut b, 1.5, 6.5, -9.5, -1.5, 2.6, 0.0, MapMat::DustGround);

    // Building block between CT-Spawn and Catwalk (seen right under green CT box on radar!)
    wall(&mut b, 6.5, 0.0, -21.0, 13.0, 6.2, -13.5);
    dec(&mut d, 6.3, 5.9, -21.2, 13.2, 6.5, -13.3, MapMat::DustTrim);

    // ==================== 4. CT-SPAWN (UNDER A-SHORT BRIDGE!) & MID DOORS ====================
    // CT-Spawn sits right at X = 4..14, Z = -34..-22 (y = 0.0, passing cleanly under A-Short at Z = -29.5..-24!)
    // Warm ceiling lamp under the A-Short bridge!
    add_hanging_lamp(&mut d, &mut lights, vec3(9.5, 2.42, -26.8), 2.6, [1.0, 0.86, 0.62], 20.0, 12.0);
    // North wall enclosing CT-Spawn back alcove
    wall(&mut b, 2.0, 0.0, -38.0, 14.0, 6.5, -34.5);
    crate_box(&mut b, 10.5, 0.0, -33.2, 12.8, 1.75, -31.0);

    // ICONIC MID DOUBLE DOORS at Z = -14.5 (aligned directly with Suicide X = -5.5..-1.5 for classic AWP mid duel!)
    wall(&mut b, -10.5, 0.0, -15.5, -5.8, 6.5, -13.8);
    wall(&mut b, -1.0, 0.0, -15.5, 1.5, 6.5, -13.8);
    wall(&mut b, -5.8, 3.6, -15.5, -1.0, 6.5, -13.8);
    dec(&mut d, -10.7, 6.2, -15.7, 1.7, 6.8, -13.6, MapMat::DustTrim);
    add_arch_z(&mut d, -5.8, -1.0, -14.65, 3.6, MapMat::DustTrim);
    // Penetrable Mid Double Doors with classic narrow sniper slit right at X = -3.4!
    door(&mut b, -5.8, 0.0, -15.0, -3.75, 3.5, -14.5);
    door(&mut b, -2.95, 0.0, -14.8, -1.0, 3.5, -14.3);

    // ICONIC XBOX right at the foot of Catwalk in Mid! (climbable via side step!)
    crate_box(&mut b, -2.2, 0.0, -3.5, 0.6, 1.85, -0.7);
    crate_box(&mut b, 0.6, 0.0, -2.8, 1.8, 0.9, -1.4);

    // Overhead utility wires strung across Mid canyon!
    for z in [-10.0, 1.0, 12.0] {
        dec(&mut d, -10.5, 5.8, z, 6.8, 5.87, z + 0.07, MapMat::SteelBeam);
    }

    // ==================== 5. LOWER TUNNELS, UPPER B-TUNNELS & BOMBSITE B (West: -X = -38..-10) ====================
    // Solid stone building block separating Lower Tunnels/Mid from T-Plat/B-Tunnels (matches radar dark L-block!)
    wall(&mut b, -22.0, 0.0, -2.5, -9.5, 7.0, 14.0);
    dec(&mut d, -22.2, 6.7, -2.7, -9.3, 7.3, 14.2, MapMat::DustTrim);
    add_window_x(&mut d, -9.45, 4.4, 4.0, 2.0, 1.6, MapMat::DustTrim);

    // Solid block separating CT-Mid from Upper Tunnels & B-Site
    wall(&mut b, -22.0, 0.0, -20.5, -10.5, 7.0, -9.0);
    dec(&mut d, -22.2, 6.7, -20.7, -10.3, 7.3, -8.8, MapMat::DustTrim);

    // LOWER TUNNELS passageway connecting Mid (X = -9.5) West into Upper Tunnels (X = -22, Z = -9.0..-2.5)!
    // Roof overhead + glowing warm tunnel lantern!
    wall(&mut b, -22.0, 3.8, -9.0, -9.5, 4.8, -2.5);
    add_hanging_lamp(&mut d, &mut lights, vec3(-15.5, 3.3, -5.8), 3.8, [1.0, 0.78, 0.44], 24.0, 13.0);

    // UPPER B-TUNNELS hall (X = -38..-22, Z = -12.0..+6.0) with ceiling rafters & lanterns!
    wall(&mut b, -38.0, 0.0, 4.8, -31.5, 6.5, 6.5);  // South entry left
    wall(&mut b, -25.5, 0.0, 4.8, -22.0, 6.5, 6.5);  // South entry right (doorway X = -31.5..-25.5)
    wall(&mut b, -31.5, 3.6, 4.8, -25.5, 6.5, 6.5);
    add_arch_z(&mut d, -31.5, -25.5, 5.65, 3.6, MapMat::DustTrim);
    // North exit wall into B-Site (exit tunnel doorway X = -32.0..-26.5, Z = -12.5..-10.5)
    wall(&mut b, -38.0, 0.0, -12.5, -32.0, 6.5, -10.5);
    wall(&mut b, -26.5, 0.0, -12.5, -22.0, 6.5, -10.5);
    wall(&mut b, -32.0, 3.6, -12.5, -26.5, 6.5, -10.5);
    add_arch_z(&mut d, -32.0, -26.5, -11.5, 3.6, MapMat::DustTrim);
    // Upper Tunnels roof, timber rafters, pillar, and glowing warm lanterns!
    wall(&mut b, -38.0, 3.8, -11.5, -22.0, 4.7, 5.8);
    for z in [-8.5, -4.5, -0.5, 3.0] {
        dec(&mut d, -38.0, 3.48, z, -22.0, 3.82, z + 0.34, MapMat::CrateWood);
    }
    add_hanging_lamp(&mut d, &mut lights, vec3(-30.0, 3.25, -6.0), 3.8, [1.0, 0.78, 0.45], 26.0, 14.0);
    add_hanging_lamp(&mut d, &mut lights, vec3(-28.5, 3.25, 1.5), 3.8, [1.0, 0.76, 0.42], 24.0, 14.0);
    wall(&mut b, -31.5, 0.0, -3.5, -29.5, 3.8, -1.5);
    crate_box(&mut b, -36.5, 0.0, -5.0, -34.2, 1.65, -2.8);

    // BOMBSITE B (NW quadrant, X = -38..-19, Z = -38..-12.5)!
    // East wall separating B-Site from CT-Mid: B-Doors (Z = -28..-23) and B-Window (Z = -20..-16)
    wall(&mut b, -20.5, 0.0, -38.0, -18.8, 6.8, -28.0);
    wall(&mut b, -20.5, 0.0, -23.0, -18.8, 6.8, -20.0);
    wall(&mut b, -20.5, 0.0, -16.0, -18.8, 6.8, -12.5);
    wall(&mut b, -20.5, 3.6, -28.0, -18.8, 6.8, -23.0); // B-Doors header
    dec(&mut d, -20.7, 6.5, -38.0, -18.6, 7.1, -12.5, MapMat::DustTrim);
    door(&mut b, -19.9, 0.0, -27.9, -19.45, 3.5, -26.0);
    door(&mut b, -19.9, 0.0, -24.8, -19.45, 3.5, -23.1);
    // B-Window sill & header (jumpable!) + outside step crate
    wall(&mut b, -20.5, 0.0, -20.0, -18.8, 1.15, -16.0);
    wall(&mut b, -20.5, 3.4, -20.0, -18.8, 6.8, -16.0);
    crate_box(&mut b, -18.8, 0.0, -18.8, -17.4, 0.65, -17.2);

    // Red Bombsite B plant zone (top-right of B-Site on radar!)
    b.push(MapBox::solid(vec3(-28.5, -0.02, -35.5), vec3(-21.0, 0.04, -28.5), MapMat::SiteMarkerB));
    dec(&mut d, -37.8, 3.6, -34.0, -37.3, 5.6, -29.5, MapMat::SiteMarkerB);
    // B-Site Back Plat / Closet ledge (top-left of B-Site on radar)
    floor(&mut b, -38.0, 0.0, -38.0, -31.0, 1.5, -30.5);
    add_ramp_z(&mut b, -37.0, -32.0, -30.5, -26.5, 1.5, 0.0, MapMat::DustGround);
    // B-Site Big Box stack + Car near B-Tunnel exit (matches radar!)
    crate_box(&mut b, -27.5, 0.0, -32.5, -24.5, 2.2, -29.5);
    crate_box(&mut b, -24.5, 0.0, -32.0, -22.8, 1.25, -30.2);
    // B-Site Car outside B-Tunnel exit
    b.push(MapBox::solid(vec3(-28.5, 0.0, -18.0), vec3(-24.8, 1.35, -15.2), MapMat::VehicleBlue));
    dec(&mut d, -27.9, 1.35, -17.4, -25.4, 2.0, -15.8, MapMat::VehicleBlue);
    dec(&mut d, -27.8, 1.42, -17.45, -25.5, 1.9, -15.75, MapMat::WindowDark);
    crate_box(&mut b, -36.5, 0.0, -23.0, -34.0, 1.75, -20.5);

    // Outside B / T-Plat crates (west side between T-Spawn & Upper Tunnels)
    crate_box(&mut b, -35.5, 0.0, 12.0, -33.0, 1.75, 14.5);
    crate_box(&mut b, -25.0, 0.0, 15.0, -22.5, 1.75, 17.5);
    dec(&mut d, -22.2, 0.0, 15.2, -21.45, 1.15, 15.95, MapMat::HazardYellow);

    // ==================== 6. DESERT CITY SKYLINE, DOMES & MINARET ====================
    // North skyline behind CT-Spawn, A-Site & B-Site
    dec(&mut d, -36.0, 0.0, -54.0, -16.0, 14.0, -40.0, MapMat::DustWall);
    dec(&mut d, -36.4, 13.7, -54.4, -15.6, 14.5, -39.6, MapMat::DustTrim);
    add_dome(&mut d, -26.0, 14.5, -47.0, 4.4, MapMat::TerracottaRoof);

    dec(&mut d, -8.0, 0.0, -56.0, 14.0, 16.5, -41.0, MapMat::DustWall);
    dec(&mut d, -8.4, 16.1, -56.4, 14.4, 16.9, -40.6, MapMat::DustTrim);
    add_window_z(&mut d, -1.0, 11.0, -40.9, 2.2, 2.6, MapMat::DustTrim);
    add_window_z(&mut d, 7.0, 11.0, -40.9, 2.2, 2.6, MapMat::DustTrim);

    // Tall desert minaret / watchtower behind A-Site
    dec(&mut d, 24.0, 0.0, -52.0, 38.0, 15.0, -40.0, MapMat::DustWall);
    dec(&mut d, 28.5, 15.0, -48.0, 33.0, 23.0, -43.5, MapMat::DustWall);
    add_dome(&mut d, 30.75, 23.0, -45.75, 2.5, MapMat::DustTrim);

    // East, South & West skyline silhouettes
    dec(&mut d, 40.0, 0.0, -24.0, 52.0, 13.5, -4.0, MapMat::DustWall);
    dec(&mut d, 39.8, 13.1, -24.2, 52.2, 14.0, -3.8, MapMat::TerracottaRoof);
    dec(&mut d, 40.0, 0.0, 6.0, 50.0, 12.0, 26.0, MapMat::DustWall);
    dec(&mut d, -26.0, 0.0, 40.0, -4.0, 14.5, 54.0, MapMat::DustWall);
    add_dome(&mut d, -15.0, 14.5, 47.0, 4.0, MapMat::DustTrim);
    dec(&mut d, 8.0, 0.0, 40.0, 30.0, 13.0, 52.0, MapMat::DustWall);
    dec(&mut d, -54.0, 0.0, -30.0, -40.0, 15.5, -10.0, MapMat::DustWall);
    dec(&mut d, -52.0, 0.0, 4.0, -40.0, 12.5, 24.0, MapMat::DustWall);

    // ==================== SPAWNS (MATCHING GREEN BOXES ON Dust_II_radar.png!) ====================
    let t_spawns = vec![
        (vec3(-10.0, 2.42, 34.0), 0.0),
        (vec3(-6.0, 2.42, 34.5), 0.0),
        (vec3(-2.0, 2.42, 34.5), 0.0),
        (vec3(2.0, 2.42, 34.0), 0.0),
        (vec3(-14.0, 2.42, 33.5), 0.0),
        (vec3(6.0, 2.42, 33.5), 0.0),
    ];

    let ct_spawns = vec![
        (vec3(6.0, 0.02, -31.5), PI),
        (vec3(9.0, 0.02, -31.5), PI),
        (vec3(12.0, 0.02, -31.5), PI),
        (vec3(6.5, 0.02, -26.5), PI),
        (vec3(9.5, 0.02, -26.5), PI),
        (vec3(3.0, 0.02, -26.5), PI * 0.5),
    ];

    let dm_spawns = vec![
        (vec3(-3.5, 2.42, 34.0), 0.0),      // T-Spawn Mid sniper
        (vec3(9.0, 0.02, -31.0), PI),       // CT-Spawn
        (vec3(26.0, 2.62, -34.0), PI * 0.8),// A-Site Goose
        (vec3(31.0, 0.02, -6.0), 0.1),      // A-Long mid
        (vec3(32.0, -1.18, 12.0), 0.0),     // A-Long Pit
        (vec3(16.0, 0.02, 22.0), 0.0),      // Outside Long
        (vec3(-26.0, 0.02, -22.0), -0.4),   // B-Site center
        (vec3(-34.0, 1.52, -34.0), PI),     // B-Site Back Plat
        (vec3(-29.0, 0.02, -2.0), 0.0),     // Upper Tunnels
        (vec3(-3.5, 0.02, 10.0), 0.0),      // Top Mid
        (vec3(4.0, 2.62, -16.0), -0.3),     // Catwalk
        (vec3(-9.0, 0.02, -22.0), PI * 0.5),// CT-Mid
    ];

    // ==================== BOT NAVIGATION GRAPH ====================
    let mut waypoints = vec![
        wp(vec3(-3.5, 2.42, 33.5), WaypointZone::TSpawn),   // 0: T-Spawn center
        wp(vec3(-28.0, 2.42, 33.0), WaypointZone::TSpawn),  // 1: T-Spawn west
        wp(vec3(16.0, 2.42, 33.0), WaypointZone::TSpawn),   // 2: T-Spawn east
        wp(vec3(-30.0, 0.02, 16.0), WaypointZone::General), // 3: Outside B / T-Plat
        wp(vec3(-28.5, 0.02, 1.0), WaypointZone::General),  // 4: Upper Tunnels south
        wp(vec3(-29.0, 0.02, -7.0), WaypointZone::General), // 5: Upper Tunnels north
        wp(vec3(-29.0, 0.02, -14.0), WaypointZone::SiteB),  // 6: B Tunnel exit
        wp(vec3(-23.5, 0.06, -28.0), WaypointZone::SiteB),  // 7: B-Site open plant spot
        wp(vec3(-21.5, 0.02, -25.5), WaypointZone::SiteB),  // 8: B-Doors inside
        wp(vec3(-14.0, 0.02, -25.5), WaypointZone::CtSpawn),// 9: CT-Mid B side
        wp(vec3(-4.0, 0.02, -23.0), WaypointZone::Mid),     // 10: CT-Mid behind Mid Doors
        wp(vec3(9.0, 0.02, -27.0), WaypointZone::CtSpawn),  // 11: CT-Spawn under A-Short
        wp(vec3(15.0, 0.6, -22.5), WaypointZone::CtSpawn),  // 12: CT A-Ramp
        wp(vec3(-3.5, 0.02, -6.0), WaypointZone::Mid),      // 13: Lower Mid
        wp(vec3(-16.0, 0.02, -5.8), WaypointZone::Mid),     // 14: Lower Tunnels
        wp(vec3(-3.5, 0.02, 11.0), WaypointZone::Mid),      // 15: Top Mid
        wp(vec3(4.0, 2.62, -16.0), WaypointZone::Mid),      // 16: Catwalk
        wp(vec3(9.5, 3.12, -26.5), WaypointZone::SiteA),    // 17: A-Short bridge
        wp(vec3(22.2, 2.68, -32.2), WaypointZone::SiteA),   // 18: A-Site default plant spot
        wp(vec3(31.5, 0.02, -10.0), WaypointZone::General), // 19: A-Long mid
        wp(vec3(26.5, 0.02, 7.0), WaypointZone::General),   // 20: Outside Long Doors (A-Long)
        wp(vec3(19.5, 0.02, 10.0), WaypointZone::General),  // 21: Inside Long House
        wp(vec3(17.0, 0.02, 20.0), WaypointZone::General),  // 22: Outside Long (Yellow Car)
    ];
    link_waypoints(
        &mut waypoints,
        &[
            (0, 1), (0, 2), (0, 15),
            (1, 3), (3, 4), (4, 5), (5, 6), (5, 14),
            (6, 7), (7, 8), (8, 9), (9, 10), (10, 11),
            (11, 12), (12, 18),
            (10, 13), (13, 14), (13, 15),
            (13, 16), (16, 17), (17, 18),
            (18, 19), (19, 20), (20, 21), (21, 22), (22, 2), (15, 22),
        ],
    );

    ActiveMap {
        id: MAP_DUST2,
        name: "de_dust2",
        boxes: b,
        decor: d,
        lights,
        t_spawns,
        ct_spawns,
        dm_spawns,
        buy_t: AabbZone { min: vec3(-22.0, 1.5, 29.0), max: vec3(16.0, 7.0, 38.0) },
        buy_ct: AabbZone { min: vec3(1.0, -0.5, -35.0), max: vec3(16.0, 3.0, -21.0) },
        site_a: AabbZone { min: vec3(20.0, 2.2, -35.0), max: vec3(31.0, 6.5, -24.5) },
        site_b: AabbZone { min: vec3(-30.0, -0.5, -37.0), max: vec3(-19.5, 4.5, -27.0) },
        waypoints,
        sky_top: [0.18, 0.44, 0.84],
        sky_bottom: [0.90, 0.80, 0.62],
        fog_color: [0.84, 0.75, 0.58],
        fog_density: 0.0075,
        sun_yaw: -0.68,
        sun_pitch: 0.72,
        sun_color: [1.0, 0.91, 0.74],
        sun_intensity: 3.1,
        ambient: [0.36, 0.40, 0.48],
    }
}

fn wp(pos: Vec3, zone: WaypointZone) -> Waypoint {
    Waypoint { pos, neighbors: Vec::new(), zone }
}

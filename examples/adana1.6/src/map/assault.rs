//! Classic CS 1.6 `cs_assault` urban industrial compound with rich architectural details:
//! - Monumental corrugated steel & weathered red-brick warehouse with exposed steel I-beam columns,
//!   interior overhead roof trusses, skylights, and hazard-striped loading gates
//! - Industrial skyline: neighboring red-brick factories, smokestacks, elevated water tower,
//!   street lamp poles, and overhead power lines
//! - Sculpted CT Armored APC Truck, shipping containers, red/yellow oil drums, HVAC ducts,
//!   and contrasting warm amber warehouse lamps + cool outdoor daylight (`PointLight`s!)

use std::f32::consts::PI;

use efeengine_core::prelude::*;

use super::{
    AabbZone, ActiveMap, DecorBox, MapBox, MapLight, MapMat, Waypoint, WaypointZone,
    add_hanging_lamp, add_ramp_x, add_ramp_z, add_window_x, add_window_z, link_waypoints,
};
use crate::protocol::MAP_ASSAULT;

pub fn build() -> ActiveMap {
    let mut b: Vec<MapBox> = Vec::with_capacity(160);
    let mut d: Vec<DecorBox> = Vec::with_capacity(240);
    let mut lights: Vec<MapLight> = Vec::with_capacity(12);

    let metal = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::solid(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::AssaultMetal));
    };
    let brick = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::solid(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::AssaultBrick));
    };
    let ground = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::solid(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::AssaultGround));
    };
    let conc = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::solid(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::DarkConcrete));
    };
    let crate_box = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::wallbang(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::CrateWood));
    };
    let door = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::wallbang(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::DustDoor));
    };
    let vent = |b: &mut Vec<MapBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        b.push(MapBox::solid(vec3(x0, y0, z0), vec3(x1, y1, z1), MapMat::VentMetal));
    };
    let dec = |d: &mut Vec<DecorBox>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32, mat: MapMat| {
        d.push(DecorBox::new(vec3(x0, y0, z0), vec3(x1, y1, z1), mat));
    };

    // ==================== MAIN ASPHALT GROUND ====================
    ground(&mut b, -32.0, -1.0, -30.0, 32.0, 0.0, 32.0);

    // Urban perimeter walls: gritty red-brick factory facades (much richer than flat concrete!)
    brick(&mut b, -32.0, 0.0, -30.0, 32.0, 11.0, -28.0); // North
    brick(&mut b, -32.0, 0.0, 30.0, 32.0, 11.0, 32.0);   // South
    brick(&mut b, -32.0, 0.0, -28.0, -30.0, 11.0, 30.0); // West
    brick(&mut b, 30.0, 0.0, -28.0, 32.0, 11.0, 30.0);   // East

    // Concrete coping ledges & recessed industrial factory windows on perimeter walls!
    dec(&mut d, -30.2, 10.6, -28.4, 30.2, 11.3, -27.5, MapMat::SteelBeam);
    dec(&mut d, -30.2, 10.6, 29.5, 30.2, 11.3, 30.4, MapMat::SteelBeam);
    dec(&mut d, -30.4, 10.6, -28.0, -29.5, 11.3, 30.0, MapMat::SteelBeam);
    dec(&mut d, 29.5, 10.6, -28.0, 30.4, 11.3, 30.0, MapMat::SteelBeam);
    for z in [-20.0, -8.0, 6.0, 18.0] {
        add_window_x(&mut d, 29.95, 6.2, z, 3.2, 2.2, MapMat::SteelBeam);
        add_window_x(&mut d, -29.95, 7.0, z, 3.2, 2.0, MapMat::SteelBeam);
    }
    for x in [-18.0, -4.0, 10.0, 22.0] {
        add_window_z(&mut d, x, 6.8, -27.95, 3.4, 2.0, MapMat::SteelBeam);
        add_window_z(&mut d, x, 6.5, 29.95, 3.4, 2.0, MapMat::SteelBeam);
    }

    // ==================== CT-SPAWN STREET & SCULPTED ARMORED APC ====================
    b.push(MapBox::solid(vec3(-4.0, 0.0, 19.0), vec3(2.5, 2.4, 22.8), MapMat::VehicleBlue));
    b.push(MapBox::solid(vec3(2.5, 0.0, 19.4), vec3(4.4, 1.5, 22.4), MapMat::VehicleBlue));
    // APC cab windshield, roof hatch, warning beacon, and 6 heavy tires
    dec(&mut d, 2.4, 1.5, 19.6, 3.5, 2.25, 22.2, MapMat::WindowDark);
    dec(&mut d, -2.5, 2.4, 20.1, 0.5, 2.65, 21.7, MapMat::SteelBeam);
    dec(&mut d, 1.2, 2.4, 20.6, 1.8, 2.68, 21.2, MapMat::EmissiveLamp);
    for &(wx, wz) in &[(-3.1, 18.9), (-0.4, 18.9), (3.1, 19.3), (-3.1, 22.9), (-0.4, 22.9), (3.1, 22.5)] {
        dec(&mut d, wx - 0.45, 0.0, wz - 0.25, wx + 0.45, 0.9, wz + 0.25, MapMat::SteelBeam);
    }
    crate_box(&mut b, 10.0, 0.0, 17.5, 12.6, 1.7, 20.0);
    conc(&mut b, -14.0, 0.0, 15.0, -8.5, 1.15, 16.0);
    dec(&mut d, -14.0, 1.0, 14.95, -8.5, 1.2, 16.05, MapMat::HazardYellow);
    conc(&mut b, 7.0, 0.0, 11.0, 13.0, 1.15, 12.0);
    dec(&mut d, 7.0, 1.0, 10.95, 13.0, 1.2, 12.05, MapMat::HazardYellow);
    crate_box(&mut b, 19.0, 0.0, 12.0, 21.8, 1.8, 14.8);
    // Street oil drums & tall steel streetlamp pole
    dec(&mut d, 12.9, 0.0, 18.0, 13.65, 1.15, 18.75, MapMat::BarrelRed);
    dec(&mut d, 13.8, 0.0, 18.3, 14.55, 1.15, 19.05, MapMat::HazardYellow);
    dec(&mut d, -16.5, 0.0, 14.0, -16.2, 7.8, 14.3, MapMat::SteelBeam);
    dec(&mut d, -16.5, 7.6, 13.9, -13.5, 7.85, 14.4, MapMat::SteelBeam);
    add_hanging_lamp(&mut d, &mut lights, vec3(-13.8, 7.3, 14.15), 7.6, [0.85, 0.92, 1.0], 28.0, 18.0);

    // ==================== ELEVATED BRIDGE / TRAIN OVERPASS (-X = -30..-21) ====================
    conc(&mut b, -30.0, 3.6, -20.0, -21.0, 4.2, 22.0);
    // Steel girder fascia running along bridge edge!
    dec(&mut d, -21.2, 3.3, -20.0, -20.8, 4.25, 22.0, MapMat::SteelBeam);
    conc(&mut b, -23.0, 0.0, 14.0, -21.2, 3.6, 15.8);
    conc(&mut b, -23.0, 0.0, 0.0, -21.2, 3.6, 1.8);
    conc(&mut b, -23.0, 0.0, -14.0, -21.2, 3.6, -12.2);
    conc(&mut b, -21.4, 4.2, -19.0, -21.0, 5.25, 19.0);
    // Steel guardrail posts & top rail on bridge
    dec(&mut d, -21.35, 5.25, -19.0, -21.05, 5.45, 19.0, MapMat::SteelBeam);
    crate_box(&mut b, -28.5, 4.2, 4.0, -25.0, 6.0, 7.5);
    crate_box(&mut b, -28.0, 4.2, -10.0, -24.5, 5.9, -6.5);
    dec(&mut d, -25.0, 4.2, -5.8, -24.25, 5.35, -5.05, MapMat::BarrelRed);
    add_ramp_z(&mut b, -29.5, -22.5, 22.0, 29.0, 4.2, 0.0, MapMat::DarkConcrete);
    add_ramp_x(&mut b, -21.0, -14.0, -12.0, -8.5, 4.2, 5.4, MapMat::VentMetal);
    // Overhead power lines from Bridge to Warehouse Roof
    for z in [-14.0, -4.0, 8.0] {
        dec(&mut d, -29.5, 8.6, z, -14.0, 8.68, z + 0.08, MapMat::SteelBeam);
    }

    // ==================== MAIN INDUSTRIAL WAREHOUSE (X = -14..22, Z = -24..4) ====================
    metal(&mut b, -14.0, 0.0, 3.0, -6.0, 5.6, 4.2);
    metal(&mut b, 2.0, 0.0, 3.0, 14.0, 5.6, 4.2);
    metal(&mut b, 17.5, 0.0, 3.0, 22.0, 5.6, 4.2);
    metal(&mut b, -6.0, 3.8, 3.0, 2.0, 5.6, 4.2);
    metal(&mut b, 14.0, 3.2, 3.0, 17.5, 5.6, 4.2);
    // Iconic hazard-yellow steel framing around the Big Main Gate & Side Door!
    dec(&mut d, -6.3, 0.0, 2.9, -5.9, 4.0, 4.35, MapMat::HazardYellow);
    dec(&mut d, 1.9, 0.0, 2.9, 2.3, 4.0, 4.35, MapMat::HazardYellow);
    dec(&mut d, -6.3, 3.75, 2.9, 2.3, 4.15, 4.35, MapMat::HazardYellow);
    dec(&mut d, 13.8, 0.0, 2.95, 14.1, 3.35, 4.3, MapMat::SteelBeam);
    dec(&mut d, 17.4, 0.0, 2.95, 17.7, 3.35, 4.3, MapMat::SteelBeam);
    dec(&mut d, 13.8, 3.15, 2.95, 17.7, 3.45, 4.3, MapMat::HazardYellow);
    // Exterior steel structural I-beam ribs along Warehouse front & side walls!
    for x in [-13.8, -9.5, 5.5, 10.5, 21.8] {
        dec(&mut d, x - 0.25, 0.0, 4.15, x + 0.25, 6.2, 4.55, MapMat::SteelBeam);
    }
    door(&mut b, -6.0, 0.0, 3.4, -3.2, 3.7, 3.85);
    door(&mut b, -0.4, 0.0, 3.4, 2.0, 3.7, 3.85);

    metal(&mut b, -14.0, 0.0, -15.5, -12.8, 5.6, 3.0);
    metal(&mut b, -14.0, 0.0, -24.0, -12.8, 5.6, -19.0);
    metal(&mut b, -14.0, 3.2, -19.0, -12.8, 5.6, -15.5);

    metal(&mut b, 20.8, 0.0, -6.5, 22.0, 5.6, 3.0);
    metal(&mut b, 20.8, 0.0, -24.0, 22.0, 5.6, -10.0);
    metal(&mut b, 20.8, 3.2, -10.0, 22.0, 5.6, -6.5);

    metal(&mut b, -14.0, 0.0, -24.0, 22.0, 5.6, -22.8);

    // Interior overhead steel roof trusses spanning warehouse ceiling (y = 4.65..5.0)!
    for z in [-19.0, -13.0, -7.0, -1.0] {
        dec(&mut d, -12.8, 4.65, z, 20.8, 5.02, z + 0.35, MapMat::SteelBeam);
    }
    // Warm amber & cool fluorescent overhead hanging warehouse lights (`PointLight`s!)
    add_hanging_lamp(&mut d, &mut lights, vec3(-5.0, 4.2, -9.0), 4.7, [1.0, 0.80, 0.48], 32.0, 17.0);
    add_hanging_lamp(&mut d, &mut lights, vec3(6.0, 4.2, -4.0), 4.7, [1.0, 0.82, 0.52], 30.0, 16.0);
    add_hanging_lamp(&mut d, &mut lights, vec3(13.0, 4.3, -18.5), 4.7, [0.78, 0.96, 0.92], 24.0, 14.0);
    add_hanging_lamp(&mut d, &mut lights, vec3(-8.0, 4.2, -19.0), 4.7, [1.0, 0.78, 0.45], 26.0, 15.0);

    // ==================== WAREHOUSE ROOF (y = 5.4) & ROOF VENT SHAFT ====================
    conc(&mut b, -14.0, 5.0, -24.0, 4.0, 5.4, 4.2);
    conc(&mut b, 7.2, 5.0, -24.0, 22.0, 5.4, 4.2);
    conc(&mut b, 4.0, 5.0, -24.0, 7.2, 5.4, -14.0);
    conc(&mut b, 4.0, 5.0, -10.8, 7.2, 5.4, 4.2);

    conc(&mut b, -14.0, 5.4, 3.6, 22.0, 6.4, 4.2);
    conc(&mut b, 21.4, 5.4, -24.0, 22.0, 6.4, 3.6);
    conc(&mut b, -14.0, 5.4, -24.0, 22.0, 6.4, -23.4);
    // Steel coping on roof parapets + glowing industrial skylight monitors!
    dec(&mut d, -14.1, 6.35, 3.5, 22.1, 6.6, 4.3, MapMat::SteelBeam);
    dec(&mut d, -10.0, 5.4, -14.0, -2.0, 6.1, -11.0, MapMat::SteelBeam);
    dec(&mut d, -9.6, 6.08, -13.6, -2.4, 6.22, -11.4, MapMat::WindowDark);
    // Roof AC units & metal exhaust duct pipes running into the Vent Shaft!
    vent(&mut b, -8.0, 5.4, -6.0, -4.5, 6.9, -2.5);
    dec(&mut d, -4.5, 5.8, -4.8, 4.0, 6.5, -3.8, MapMat::VentMetal);
    vent(&mut b, 13.0, 5.4, -18.0, 16.5, 6.9, -14.5);
    dec(&mut d, 7.6, 5.8, -16.8, 13.0, 6.45, -15.8, MapMat::VentMetal);
    crate_box(&mut b, -3.0, 5.4, -19.0, 0.0, 6.8, -16.2);

    add_ramp_z(&mut b, 23.0, 27.5, -5.0, 9.0, 5.4, 0.0, MapMat::VentMetal);
    vent(&mut b, 22.0, 5.0, -6.0, 27.5, 5.4, -2.0);

    // Roof Vent Hood
    vent(&mut b, 3.6, 5.4, -14.4, 7.6, 6.6, -14.0);
    vent(&mut b, 3.6, 5.4, -14.0, 4.0, 6.6, -10.4);
    vent(&mut b, 7.2, 5.4, -14.0, 7.6, 6.6, -10.4);
    dec(&mut d, 3.5, 6.55, -14.5, 7.7, 6.8, -10.3, MapMat::HazardYellow);
    vent(&mut b, 2.5, 2.3, -15.5, 8.5, 2.6, -9.5);

    // ==================== WAREHOUSE INTERIOR: GROUND FLOOR (SITE B) & UPPER LOFT (SITE A) ====================
    b.push(MapBox::solid(vec3(-8.5, -0.02, -13.5), vec3(-0.5, 0.04, -5.5), MapMat::SiteMarkerB));
    crate_box(&mut b, -9.5, 0.0, -5.0, -6.5, 2.1, -2.2);
    crate_box(&mut b, -3.0, 0.0, -10.5, 0.2, 2.0, -7.8);
    crate_box(&mut b, 4.5, 0.0, -4.5, 8.0, 2.2, -1.5);
    crate_box(&mut b, 12.0, 0.0, -7.0, 15.2, 1.9, -4.0);
    crate_box(&mut b, -10.5, 0.0, -17.5, -7.5, 2.0, -14.8);
    dec(&mut d, 8.3, 0.0, -3.8, 9.05, 1.15, -3.05, MapMat::BarrelRed);
    dec(&mut d, -6.2, 0.0, -4.2, -5.45, 1.15, -3.45, MapMat::HazardYellow);

    // Upper Loft / Security Hut (Site A)
    conc(&mut b, 0.0, 2.2, -22.8, 20.5, 2.6, -14.0);
    b.push(MapBox::solid(vec3(9.0, 2.58, -21.5), vec3(16.5, 2.64, -15.2), MapMat::SiteMarkerA));
    metal(&mut b, 0.0, 2.6, -14.4, 7.0, 3.65, -14.0);
    metal(&mut b, 10.5, 2.6, -14.4, 20.5, 4.8, -14.0);
    dec(&mut d, 0.0, 3.6, -14.45, 7.0, 3.78, -13.95, MapMat::HazardYellow);
    crate_box(&mut b, 15.5, 2.6, -21.8, 18.2, 4.2, -19.2);
    add_ramp_x(&mut b, -5.5, 0.0, -22.2, -18.5, 0.0, 2.6, MapMat::VentMetal);
    add_ramp_z(&mut b, 16.5, 20.2, -14.0, -7.5, 2.6, 0.0, MapMat::VentMetal);

    // ==================== INDUSTRIAL CITY SKYLINE (SMOKESTACKS, WATER TOWER, FACTORIES!) ====================
    // Tall neighboring red-brick factory behind North wall + twin smokestacks!
    dec(&mut d, -28.0, 0.0, -48.0, -4.0, 17.0, -31.0, MapMat::AssaultBrick);
    dec(&mut d, -24.0, 17.0, -42.0, -21.5, 29.0, -39.5, MapMat::DarkConcrete); // smokestack 1
    dec(&mut d, -24.2, 26.5, -42.2, -21.3, 27.8, -39.3, MapMat::BarrelRed);    // warning band
    dec(&mut d, -14.0, 17.0, -42.0, -11.5, 27.0, -39.5, MapMat::DarkConcrete); // smokestack 2
    dec(&mut d, -14.2, 24.5, -42.2, -11.3, 25.8, -39.3, MapMat::BarrelRed);

    // Classic industrial Water Tower on steel stilts behind North-East!
    for &(lx, lz) in &[(16.0, -38.0), (21.0, -38.0), (16.0, -43.0), (21.0, -43.0)] {
        dec(&mut d, lx - 0.35, 10.0, lz - 0.35, lx + 0.35, 20.5, lz + 0.35, MapMat::SteelBeam);
    }
    dec(&mut d, 15.0, 20.5, -44.0, 22.0, 25.5, -37.0, MapMat::CrateWood);   // tank body
    dec(&mut d, 14.5, 25.5, -44.5, 22.5, 26.8, -36.5, MapMat::SteelBeam);   // conical roof base
    dec(&mut d, 16.2, 26.8, -42.8, 20.8, 28.0, -38.2, MapMat::SteelBeam);

    // Neighboring warehouses East & West
    dec(&mut d, 32.0, 0.0, -22.0, 46.0, 16.0, 8.0, MapMat::AssaultMetal);
    dec(&mut d, 32.0, 0.0, 14.0, 48.0, 14.0, 30.0, MapMat::AssaultBrick);
    dec(&mut d, -48.0, 0.0, -20.0, -32.0, 18.0, 12.0, MapMat::AssaultBrick);

    // ==================== SPAWNS ====================
    let t_spawns = vec![
        (vec3(4.0, 2.62, -20.5), 0.0),
        (vec3(11.0, 2.62, -20.5), 0.0),
        (vec3(17.0, 2.62, -17.5), 0.2),
        (vec3(-7.0, 0.02, -21.0), 0.0),
        (vec3(-2.0, 0.02, -18.0), 0.0),
        (vec3(12.0, 0.02, -12.0), 0.0),
    ];

    let ct_spawns = vec![
        (vec3(-4.0, 0.02, 26.0), 0.0),
        (vec3(0.0, 0.02, 26.5), 0.0),
        (vec3(4.0, 0.02, 26.0), 0.0),
        (vec3(-10.0, 0.02, 25.0), 0.0),
        (vec3(10.0, 0.02, 25.0), 0.0),
        (vec3(15.0, 0.02, 24.0), 0.0),
    ];

    let dm_spawns = vec![
        (vec3(0.0, 0.02, 26.0), 0.0),
        (vec3(-26.0, 4.22, 12.0), -0.4),
        (vec3(-26.0, 4.22, -14.0), -1.2),
        (vec3(-5.0, 5.42, -12.0), 0.0),
        (vec3(12.0, 5.42, -5.0), PI),
        (vec3(-5.0, 0.02, -10.0), 0.2),
        (vec3(12.0, 2.62, -18.5), PI),
        (vec3(25.0, 0.02, 16.0), 0.3),
        (vec3(-17.0, 0.02, -16.0), -0.6),
        (vec3(14.0, 0.02, -2.0), PI * 0.5),
    ];

    // ==================== BOT NAVIGATION GRAPH ====================
    let mut waypoints = vec![
        wp(vec3(0.0, 0.02, 25.0), WaypointZone::CtSpawn),
        wp(vec3(-15.0, 0.02, 23.0), WaypointZone::CtSpawn),
        wp(vec3(15.0, 0.02, 22.0), WaypointZone::CtSpawn),
        wp(vec3(-25.5, 4.22, 18.0), WaypointZone::Mid),
        wp(vec3(-25.5, 4.22, -10.0), WaypointZone::Mid),
        wp(vec3(-10.0, 5.42, -10.0), WaypointZone::Mid),
        wp(vec3(5.5, 5.42, -12.4), WaypointZone::Mid),
        wp(vec3(16.0, 5.42, -4.0), WaypointZone::Mid),
        wp(vec3(25.0, 0.02, 10.0), WaypointZone::General),
        wp(vec3(25.0, 0.02, -8.0), WaypointZone::General),
        wp(vec3(-2.0, 0.02, 9.0), WaypointZone::Mid),
        wp(vec3(-2.0, 0.02, -2.0), WaypointZone::SiteB),
        wp(vec3(-5.0, 0.02, -10.0), WaypointZone::SiteB),
        wp(vec3(-17.0, 0.02, -17.0), WaypointZone::General),
        wp(vec3(-7.0, 0.02, -20.0), WaypointZone::TSpawn),
        wp(vec3(5.5, 2.62, -12.4), WaypointZone::SiteA),
        wp(vec3(12.0, 2.62, -18.0), WaypointZone::SiteA),
        wp(vec3(16.0, 0.02, 8.0), WaypointZone::General),
        wp(vec3(16.0, 0.02, -3.0), WaypointZone::General),
    ];
    link_waypoints(
        &mut waypoints,
        &[
            (0, 1), (0, 2), (0, 10),
            (1, 3), (1, 10), (1, 13),
            (3, 4), (4, 5), (5, 6), (5, 7),
            (6, 15),
            (7, 8), (2, 8), (2, 17), (8, 9),
            (10, 11), (11, 12), (12, 14), (13, 14),
            (14, 15), (14, 16), (15, 16),
            (17, 18), (18, 12), (18, 9), (18, 16),
        ],
    );

    ActiveMap {
        id: MAP_ASSAULT,
        name: "cs_assault",
        boxes: b,
        decor: d,
        lights,
        t_spawns,
        ct_spawns,
        dm_spawns,
        buy_t: AabbZone { min: vec3(-12.0, 0.0, -23.0), max: vec3(20.0, 5.2, -12.0) },
        buy_ct: AabbZone { min: vec3(-16.0, 0.0, 18.0), max: vec3(18.0, 5.0, 30.0) },
        site_a: AabbZone { min: vec3(7.5, 2.2, -22.5), max: vec3(18.5, 5.2, -14.5) },
        site_b: AabbZone { min: vec3(-10.0, -0.5, -14.5), max: vec3(1.0, 3.5, -4.5) },
        waypoints,
        sky_top: [0.14, 0.22, 0.34],
        sky_bottom: [0.50, 0.56, 0.62],
        fog_color: [0.44, 0.50, 0.56],
        fog_density: 0.011,
        sun_yaw: 0.72,
        sun_pitch: 0.66,
        sun_color: [0.88, 0.93, 1.0],
        sun_intensity: 2.4,
        ambient: [0.30, 0.34, 0.40],
    }
}

fn wp(pos: Vec3, zone: WaypointZone) -> Waypoint {
    Waypoint { pos, neighbors: Vec::new(), zone }
}

# Adana 1.6 — Sculta 3D Asset Manifest

All 23 models below were designed in Sculta-Pipe (`sculta/`) and compiled with `sculta eval --strict --scene` (`WT=ok, NM=0, B=0`) into glTF 2.0 binary (`.glb`) files ready for `efeengine-render3d` (`Assets3D::add_glb`).

## Coordinate Convention

Sculta operates in Z-up meters and exports standard glTF 2.0 Y-up meters:

- **Sculta `(x, y, z)` → efeengine/glTF `(x, y_up = z, z_south = -y)`**
- **Weapons (`assets/models/weapons/*.glb`)**: Grip sits near origin `(0, 0, 0)`, barrel points along `-Z` in glTF (`+Y` in Sculta), up is `+Y` in glTF (`+Z` in Sculta). Ready for direct FPS viewmodel attachment without axis rotation.
- **Characters (`assets/models/characters/*.glb`)**: Soles planted at `y = 0.00 m`, crown at `y = 1.80 m`, facing `-Z` in glTF.
- **Maps (`assets/models/maps/*.glb`)**: Exact 1:1 coordinate alignment with `src/map/dust2.rs` and `src/map/assault.rs` collision AABBs (`Transform3D::default()` at world origin).

## Rebuilding All Assets

```bash
./sculta/build_all.sh
```

Studio preview renders for every model are saved in `sculta/previews/`.

## Inventory (23 GLBs)

### Weapons (`assets/models/weapons/`)
- `ak47.glb` — Contoured wood stock/handguard, curved banana mag, receiver, dust cover, charging handle, gas tube, slanted compensator, glowing tritium front sight.
- `m4a1.glb` — Collapsible SOPMOD stock, buffer tube, carry handle with sight arch, ribbed RIS handguard, front A-frame sight, threaded suppressor, STANAG mag.
- `awp.glb` — Olive-drab thumbhole chassis, cheek rest, chrome bolt knob, heavy barrel with dual-baffle muzzle brake, dual scope rings + telescopic optic with blue lenses, folded bipod.
- `mp5.glb` — Telescoping wire stock, Navy grip, tropical forend, cocking tube/handle, drum rear sight, hooded circular front sight, curved 9mm mag.
- `deagle.glb` — Brushed chrome triangular-ribbed barrel shroud, serrated slide, rubber wrap grip, hammer, tritium sights.
- `usp.glb` — Matte serrated slide, polymer frame, exposed chrome barrel neck, threaded tactical suppressor, green tritium sights.
- `glock18.glb` — Boxy serrated slide, angled polymer frame & trigger guard, flush magazine baseplate, combat sights.
- `knife.glb` — Curved clip-point brushed stainless blade with fuller groove & spine serrations, crossguard, ribbed olive grip, steel pommel.

### Equipment, VFX & Hero Map Props (`assets/models/props/`)
- `c4.glb` — Twin strapped putty blocks, duct tape straps, timer housing, backlit LCD, 3×3 keypad, red/blue detonator wires, red armed LED dome.
- `grenade_he.glb` — Revolved grooved fragmentation shell, yellow HE band, fuse, safety spoon, pull pin ring.
- `grenade_flash.glb` — Aluminum M84 canister with 12 recessed dark vent ports, inner core, blue stun band, fuse, lever spoon, pull ring.
- `grenade_smoke.glb` — Matte-grey M18 canister with crimped rims, green smoke band, fuse, safety lever, pull ring.
- `smoke_cloud.glb` — Multi-lobed sculpted icosphere smoke cloud (`~4.6 × 4.6 × 3.7 m`, replaces box stacks).
- `muzzle_flash.glb` — Radial starburst plasma core + 6 angled directional flame fins along `-Z`.
- `dust2_car.glb` — Sculpted 90s sedan with wheel arches, 4 tires & steel rims, flush windshield/rear/side glass, bumpers, headlights & taillights.
- `assault_apc.glb` — CT SWAT 6×6 Armored APC with sloped glacis, flush armored windshield, side ports, roof turret hatch, red/blue strobe lightbar, headlights & 6 heavy tires.
- `crate_wood.glb` — Framed military supply crate (`1.8 m` cube) with recessed panels, diagonal braces & steel corner brackets.
- `oil_barrel.glb` — Revolved 55-gallon corrugated steel oil drum with rolling hoops, white band & top bung caps.
- `hanging_lamp.glb` — Conical industrial pendant shade, suspension rod, canopy & glowing bulb.

### Characters (`assets/models/characters/`)
- `soldier_ct.glb` — Counter-Terrorist (GIGN/SWAT) in navy uniform, Kevlar plate carrier, triple STANAG pouches, rear comms pack + antenna, shoulder pauldrons, knee pads, PASGT helmet & curved smoked blue visor.
- `soldier_t.glb` — Terrorist (Phoenix/Leet Crew) in olive desert fatigues, rolled sleeves, bare forearms, chest harness, AK mag pouches, balaclava, burnt-orange headband & twin amber goggles.

### Full Redesigned Maps (`assets/models/maps/`)
- `de_dust2.glb` — Full 1:1 `de_dust2` terrain, smooth ramps, elevated T-Spawn/Suicide/A-Short Bridge/Catwalk/A-Site/Pit, 4 true curved Moroccan stone archways, penetrable double doors, instanced framed crates, 3 sculpted sedans, corrugated oil barrels, hanging tunnel lanterns, dark arched windows, desert skyline, 4 revolved domes & octagonal minaret.
- `cs_assault.glb` — Full 1:1 `cs_assault` asphalt compound, red-brick factory perimeter with recessed factory windows, elevated Train Overpass Bridge, corrugated steel Warehouse with exterior I-beams, interior roof trusses, sawtooth roof skylight, HVAC units & cylindrical ducts, open hazard-yellow Roof Vent drop shaft, sculpted CT APC, instanced crates/barrels/lamps, tapered twin smokestacks & cylindrical timber-stave Water Tower on grounded steel stilts.

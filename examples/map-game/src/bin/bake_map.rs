//! CLI tool that bakes Natural Earth Admin-1 GeoJSON and `maps/bake.toml` into `assets/world.map`
//! (plus `assets/names_tr.ron` and optional debug PNGs).

use std::path::{Path, PathBuf};

use map_game::bake::png_debug::render_debug_png;
use map_game::bake::{bake_world, format_report};
use map_game::map::MapData;

fn main() {
    if let Err(e) = run() {
        eprintln!("bake_map: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut maps_dir: Option<PathBuf> = None;
    let mut config_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut from_map: Option<PathBuf> = None;
    let mut png_path: Option<PathBuf> = None;
    let mut bounds: Option<[f64; 4]> = None;
    let mut size: u32 = 1600;
    let mut list_country: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--maps" => {
                i += 1;
                maps_dir = Some(PathBuf::from(args.get(i).ok_or("--maps needs a path")?));
            }
            "--config" => {
                i += 1;
                config_path = Some(PathBuf::from(args.get(i).ok_or("--config needs a path")?));
            }
            "--out" => {
                i += 1;
                out_path = Some(PathBuf::from(args.get(i).ok_or("--out needs a path")?));
            }
            "--from-map" => {
                i += 1;
                from_map = Some(PathBuf::from(args.get(i).ok_or("--from-map needs a path")?));
            }
            "--png" => {
                i += 1;
                png_path = Some(PathBuf::from(args.get(i).ok_or("--png needs a path")?));
            }
            "--bounds" => {
                i += 1;
                let raw = args.get(i).ok_or("--bounds needs w,s,e,n")?;
                let nums: Vec<f64> = raw
                    .split(',')
                    .map(|s| s.parse::<f64>().map_err(|e| format!("bad --bounds value {s:?}: {e}")))
                    .collect::<Result<_, _>>()?;
                if nums.len() != 4 {
                    return Err("--bounds must be w,s,e,n".into());
                }
                bounds = Some([nums[0], nums[1], nums[2], nums[3]]);
            }
            "--size" => {
                i += 1;
                let raw = args.get(i).ok_or("--size needs a number")?;
                size = raw.parse::<u32>().map_err(|e| format!("bad --size value {raw:?}: {e}"))?;
            }
            "--list-country" => {
                i += 1;
                list_country = Some(args.get(i).ok_or("--list-country needs a country code")?.to_owned());
            }
            "-h" | "--help" => {
                println!(
                    "Usage: bake_map [--maps DIR] [--config FILE] [--out FILE] [--from-map FILE] [--list-country CC] [--png FILE [--bounds w,s,e,n] [--size N]]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        i += 1;
    }

    let map = if let Some(path) = from_map {
        let bytes = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        MapData::from_bytes(&bytes).map_err(|e| format!("load {}: {e}", path.display()))?
    } else {
        let default_base = if Path::new("maps/bake.toml").exists() { PathBuf::from(".") } else { PathBuf::from("examples/map-game") };
        let maps = maps_dir.unwrap_or_else(|| default_base.join("maps"));
        let config = config_path.unwrap_or_else(|| maps.join("bake.toml"));
        let out = out_path.unwrap_or_else(|| default_base.join("assets/world.map"));
        let (map, _names_tr, report) = bake_world(&maps, &config)?;
        let bytes = map.to_bytes().map_err(|e| format!("serialize failed: {e}"))?;
        if let Some(parent) = out.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        }
        std::fs::write(&out, &bytes).map_err(|e| format!("write {}: {e}", out.display()))?;
        let t_reload = std::time::Instant::now();
        let reloaded = MapData::from_bytes(&bytes).map_err(|e| format!("reload verify failed: {e}"))?;
        let reload_ms = t_reload.elapsed().as_secs_f64() * 1000.0;
        if reloaded != map {
            return Err("round-trip mismatch: from_bytes(to_bytes(map)) != map".into());
        }
        print!("{}", format_report(&report));
        println!("Wrote {} (reload verified in {:.1} ms)", out.display(), reload_ms);
        map
    };

    if let Some(code) = list_country {
        let ci = map.country_index(&code).ok_or_else(|| format!("country {code} not found"))?;
        let mut items: Vec<_> = map.provinces.iter().filter(|p| p.country == ci).collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        println!("{} ({}): {} provinces", code, map.countries[ci as usize].name, items.len());
        for p in items {
            println!("  {:<26} {:<34} {:>10.0} km²  nbs={}", p.id, p.name, p.area_km2, p.neighbours.len());
        }
    }
    if let Some(png) = png_path {
        render_debug_png(&map, &png, bounds, size)?;
        println!("Wrote PNG {}", png.display());
    }
    Ok(())
}

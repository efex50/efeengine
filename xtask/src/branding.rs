//! Branding of the web build from the example's `.efproj` (docs/PWA_PLAN.md P4.2): the web app
//! manifest, the page's title and meta tags and the icons. Runs after the template and the
//! example's `web/` overrides are copied and before `asset-manifest.json` is written.
//! `scripts/web.py` calls it through `cargo xtask pwa-meta`, so both frontends give the same bytes.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use efeengine_project::{Project as ProjectFile, Pwa};

use crate::pwa::json_string;
use crate::util::step;

const DEFAULT_COLOR: &str = "#1a1a2e";
/// Largest side of a source icon; a bigger one is a mistake, not an icon.
const MAX_ICON_SIDE: u32 = 8192;
/// The share of a maskable icon that every platform's mask keeps.
const MASKABLE_SCALE: f64 = 0.8;

/// Applies `example_dir`'s first `*.efproj` to the assembled site in `out`; nothing happens
/// without one. `template_title` is what `{{TITLE}}` was replaced by. A file the example ships in
/// `web/` is left as it is.
pub fn apply(example_dir: &Path, out: &Path, template_title: &str) -> Result<()> {
    let Some(file) = project_file(example_dir)? else { return Ok(()) };
    let text = fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let project = efeengine_project::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    let pwa = project.pwa.clone().unwrap_or_default();
    let overrides = example_dir.join("web");
    step(format!("PWA: branding from {}", file.file_name().unwrap_or_default().to_string_lossy()));

    if !overrides.join("manifest.webmanifest").is_file() {
        let path = out.join("manifest.webmanifest");
        fs::write(&path, web_manifest(&project, &pwa)).with_context(|| format!("writing {}", path.display()))?;
    }
    let index = out.join("index.html");
    if index.is_file() {
        let html = fs::read_to_string(&index).with_context(|| format!("reading {}", index.display()))?;
        fs::write(&index, brand_html(&html, template_title, &project, &pwa)).with_context(|| format!("writing {}", index.display()))?;
    }
    if let Some(icon) = &pwa.icon {
        write_icons(&example_dir.join(icon), &overrides.join("icons"), &out.join("icons"), background(&pwa))?;
    }
    Ok(())
}

/// A build that ships mods (`mods/*.efmod`) takes more: the installed app is offered for
/// `.efmod` files, which the page receives through `launchQueue` (templates/web/mods.js).
pub fn handle_mod_files(out: &Path) -> Result<()> {
    let Ok(mods) = fs::read_dir(out.join("mods")) else { return Ok(()) };
    let manifest = out.join("manifest.webmanifest");
    if !manifest.is_file() || !mods.flatten().any(|e| e.path().extension().is_some_and(|x| x == "efmod")) {
        return Ok(());
    }
    let text = fs::read_to_string(&manifest).with_context(|| format!("reading {}", manifest.display()))?;
    // An override that declares its own handlers is left as it is.
    let Some(body) = text.trim_start().strip_prefix('{').filter(|_| !text.contains("\"file_handlers\"")) else {
        return Ok(());
    };
    let entry = concat!(
        "{\n",
        "    \"file_handlers\": [{ \"action\": \"./\", \"accept\": { \"application/x-efmod\": [\".efmod\"] } }],\n",
        "    \"launch_handler\": { \"client_mode\": \"focus-existing\" },"
    );
    fs::write(&manifest, format!("{entry}{body}")).with_context(|| format!("writing {}", manifest.display()))
}

fn project_file(dir: &Path) -> Result<Option<PathBuf>> {
    let mut found = Vec::new();
    for e in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = e?.path();
        if path.is_file() && path.extension().is_some_and(|x| x == "efproj") {
            found.push(path);
        }
    }
    found.sort();
    Ok(found.into_iter().next())
}

fn background(pwa: &Pwa) -> &str {
    pwa.background_color.as_deref().unwrap_or(DEFAULT_COLOR)
}

/// Without an `id`, so that it defaults to the resolved `start_url`: a relative `id` resolves against
/// the origin, not the manifest, and would make every game of a site the same installed app.
fn web_manifest(project: &ProjectFile, pwa: &Pwa) -> String {
    let mut fields = vec![
        ("name", json_string(&project.name)),
        ("short_name", json_string(pwa.short_name.as_deref().unwrap_or(&project.name))),
        ("start_url", json_string("./")),
        ("scope", json_string("./")),
        ("display", json_string(pwa.display.as_deref().unwrap_or("fullscreen"))),
    ];
    if let Some(o) = &pwa.orientation {
        fields.push(("orientation", json_string(o)));
    }
    fields.push(("background_color", json_string(background(pwa))));
    fields.push(("theme_color", json_string(pwa.theme_color.as_deref().unwrap_or(DEFAULT_COLOR))));
    let icons = [("icon-192.png", 192, "any"), ("icon-512.png", 512, "any"), ("icon-maskable-512.png", 512, "maskable")].map(
        |(name, size, purpose)| {
            format!(
                "        {{ \"src\": \"icons/{name}\", \"sizes\": \"{size}x{size}\", \"type\": \"image/png\", \"purpose\": \"{purpose}\" }}"
            )
        },
    );
    let body: String = fields.iter().map(|(k, v)| format!("    \"{k}\": {v},\n")).collect();
    format!("{{\n{body}    \"icons\": [\n{}\n    ]\n}}\n", icons.join(",\n"))
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Replaces the value of `<meta name="{name}" content="...">`, if the page has that tag.
fn set_meta(html: &str, name: &str, value: &str) -> String {
    let open = format!("<meta name=\"{name}\" content=\"");
    let Some(start) = html.find(&open).map(|i| i + open.len()) else { return html.to_string() };
    let Some(end) = html[start..].find('"').map(|i| start + i) else { return html.to_string() };
    format!("{}{}{}", &html[..start], html_escape(value), &html[end..])
}

fn brand_html(html: &str, template_title: &str, project: &ProjectFile, pwa: &Pwa) -> String {
    let title = html_escape(&project.name);
    let old = html_escape(template_title);
    let mut out = html
        .replace(&format!("<title>{old}</title>"), &format!("<title>{title}</title>"))
        .replace(&format!("<h1>{old}</h1>"), &format!("<h1>{title}</h1>"));
    out = set_meta(&out, "apple-mobile-web-app-title", pwa.short_name.as_deref().unwrap_or(&project.name));
    set_meta(&out, "theme-color", pwa.theme_color.as_deref().unwrap_or(DEFAULT_COLOR))
}

/// Straight-alpha RGBA8 pixels.
struct Image {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

fn read_png(path: &Path) -> Result<Image> {
    let file = File::open(path).with_context(|| format!("opening the icon {}", path.display()))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().with_context(|| format!("{} is not a PNG", path.display()))?;
    let (width, height) = reader.info().size();
    if width > MAX_ICON_SIDE || height > MAX_ICON_SIDE {
        bail!("{}: {width}x{height} is larger than {MAX_ICON_SIDE}x{MAX_ICON_SIDE}", path.display());
    }
    let mut buf = vec![0; reader.output_buffer_size().context("icon too large")?];
    let frame = reader.next_frame(&mut buf).with_context(|| format!("decoding {}", path.display()))?;
    buf.truncate(frame.buffer_size());
    let data = match frame.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => buf.as_chunks::<2>().0.iter().flat_map(|&[g, a]| [g, g, g, a]).collect(),
        other => bail!("{}: unexpected color type {other:?}", path.display()),
    };
    Ok(Image { width, height, data })
}

fn write_png(path: &Path, image: &Image) -> Result<()> {
    let file = File::create(path).with_context(|| format!("writing {}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&image.data)?;
    Ok(())
}

/// Area-weighted resample (premultiplied, so transparent pixels do not tint the edges).
fn resize(src: &Image, width: u32, height: u32) -> Image {
    // The source pixels a destination pixel covers along one axis, with their share of it.
    let spans = |from: u32, to: u32| -> Vec<Vec<(usize, f64)>> {
        (0..to)
            .map(|i| {
                let step = f64::from(from) / f64::from(to);
                let (lo, hi) = (f64::from(i) * step, f64::from(i + 1) * step);
                (lo as usize..(hi.ceil() as usize).min(from as usize))
                    .map(|p| (p, (hi.min(p as f64 + 1.0) - lo.max(p as f64)) / step))
                    .collect()
            })
            .collect()
    };
    let (xs, ys) = (spans(src.width, width), spans(src.height, height));
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for row in &ys {
        for col in &xs {
            let mut sum = [0.0f64; 4];
            for &(y, wy) in row {
                for &(x, wx) in col {
                    let p = &src.data[(y * src.width as usize + x) * 4..][..4];
                    let a = f64::from(p[3]) * wx * wy;
                    for c in 0..3 {
                        sum[c] += f64::from(p[c]) * a;
                    }
                    sum[3] += a;
                }
            }
            let color = |c: f64| if sum[3] > 0.0 { (c / sum[3]).round().clamp(0.0, 255.0) as u8 } else { 0 };
            data.extend([color(sum[0]), color(sum[1]), color(sum[2]), sum[3].round().clamp(0.0, 255.0) as u8]);
        }
    }
    Image { width, height, data }
}

/// `#rgb` or `#rrggbb` (checked by the project parser).
fn rgb(color: &str) -> [u8; 3] {
    let hex = color.trim_start_matches('#');
    let digit = |i: usize| hex.as_bytes().get(i).and_then(|&b| (b as char).to_digit(16)).unwrap_or(0) as u8;
    if hex.len() == 3 { [0, 1, 2].map(|i| digit(i) * 17) } else { [0, 2, 4].map(|i| digit(i) * 16 + digit(i + 1)) }
}

/// A square icon of side `size`: `src` fitted into the centered `scale` share of it, on `fill`
/// or on transparency.
fn compose(src: &Image, size: u32, scale: f64, fill: Option<[u8; 3]>) -> Image {
    let room = f64::from(size) * scale;
    let fit = room / f64::from(src.width.max(src.height));
    let side = |s: u32| ((f64::from(s) * fit).round() as u32).clamp(1, size);
    let art = resize(src, side(src.width), side(src.height));
    let back = fill.map_or([0; 4], |[r, g, b]| [r, g, b, 255]);
    let mut data: Vec<u8> = back.repeat((size * size) as usize);
    let (left, top) = ((size - art.width) / 2, (size - art.height) / 2);
    for y in 0..art.height {
        for x in 0..art.width {
            let s = &art.data[((y * art.width + x) * 4) as usize..][..4];
            let d = &mut data[(((y + top) * size + x + left) * 4) as usize..][..4];
            if fill.is_none() {
                d.copy_from_slice(s);
                continue;
            }
            let a = u32::from(s[3]);
            for c in 0..3 {
                d[c] = ((u32::from(s[c]) * a + u32::from(d[c]) * (255 - a) + 127) / 255) as u8;
            }
        }
    }
    Image { width: size, height: size, data }
}

fn write_icons(source: &Path, overrides: &Path, out: &Path, background: &str) -> Result<()> {
    let art = read_png(source)?;
    fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let fill = Some(rgb(background));
    let icons = [
        ("icon-192.png", 192, 1.0, None),
        ("icon-512.png", 512, 1.0, None),
        ("icon-maskable-512.png", 512, MASKABLE_SCALE, fill),
        // iOS paints transparency black.
        ("apple-touch-icon.png", 180, 1.0, fill),
    ];
    for (name, size, scale, fill) in icons {
        if !overrides.join(name).is_file() {
            write_png(&out.join(name), &compose(&art, size, scale, fill))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EFPROJ: &str = r##"<Project Sdk="efeengine/1">
  <PropertyGroup><Name>Coin &amp; "Dash"</Name><Package>coin_dash</Package><StartScene>scenes/a.ron</StartScene><EngineVersion>1</EngineVersion></PropertyGroup>
  <Pwa><ShortName>Coins</ShortName><Display>standalone</Display><Orientation>landscape</Orientation><ThemeColor>#102030</ThemeColor><BackgroundColor>#f00</BackgroundColor><Icon>art.png</Icon></Pwa>
</Project>"##;

    struct Dir(PathBuf);

    impl Dir {
        /// An example folder with the project file and an assembled site under `dist/`.
        fn new(tag: &str, efproj: Option<&str>) -> Dir {
            let dir = std::env::temp_dir().join(format!("xtask-brand-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("dist/icons")).unwrap();
            if let Some(p) = efproj {
                fs::write(dir.join("g.efproj"), p).unwrap();
            }
            let tpl = crate::util::engine_root().join("templates/web");
            let html = fs::read_to_string(tpl.join("index.html")).unwrap().replace("{{TITLE}}", "coin_dash");
            fs::write(dir.join("dist/index.html"), html).unwrap();
            // A wide source: the left half opaque green, the right half transparent.
            let data = (0..16 * 8).flat_map(|i| if i % 16 < 8 { [0, 255, 0, 255] } else { [0, 0, 0, 0] }).collect();
            write_png(&dir.join("art.png"), &Image { width: 16, height: 8, data }).unwrap();
            Dir(dir)
        }
        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.0.join("dist").join(name)).unwrap()
        }
        fn pixel(&self, icon: &str, x: u32, y: u32) -> (u32, [u8; 4]) {
            let i = read_png(&self.0.join("dist/icons").join(icon)).unwrap();
            assert_eq!(i.width, i.height);
            (i.width, i.data[((y * i.width + x) * 4) as usize..][..4].try_into().unwrap())
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn writes_manifest_meta_tags_and_icons_from_the_project_file() {
        let d = Dir::new("full", Some(EFPROJ));
        apply(&d.0, &d.0.join("dist"), "coin_dash").unwrap();
        let manifest = d.read("manifest.webmanifest");
        // a relative id would be the same app for every game of a site
        for text in [manifest.as_str(), include_str!("../../templates/web/manifest.webmanifest")] {
            assert!(!text.contains("\"id\""), "{text}");
        }
        for part in [
            r#""name": "Coin & \"Dash\"""#,
            r#""short_name": "Coins""#,
            r#""display": "standalone""#,
            r#""orientation": "landscape""#,
            r##""theme_color": "#102030""##,
            r##""background_color": "#f00""##,
        ] {
            assert!(manifest.contains(part), "{part}: {manifest}");
        }
        let html = d.read("index.html");
        assert!(html.contains("<title>Coin &amp; &quot;Dash&quot;</title>"), "title");
        assert!(html.contains("<meta name=\"theme-color\" content=\"#102030\">"));
        assert!(html.contains("<meta name=\"apple-mobile-web-app-title\" content=\"Coins\">"));
        assert!(!html.contains("<h1>coin_dash</h1>"));
        // Sizes; the wide art is centered: green on the left, clear above it.
        assert_eq!(d.pixel("icon-192.png", 10, 96), (192, [0, 255, 0, 255]));
        assert_eq!(d.pixel("icon-192.png", 10, 10).1, [0; 4]);
        assert_eq!(d.pixel("icon-512.png", 500, 256), (512, [0; 4]));
        // Maskable: background to the edge, art inside the safe zone.
        assert_eq!(d.pixel("icon-maskable-512.png", 10, 256), (512, [255, 0, 0, 255]));
        assert_eq!(d.pixel("icon-maskable-512.png", 100, 256).1, [0, 255, 0, 255]);
        // Apple: opaque everywhere.
        assert_eq!(d.pixel("apple-touch-icon.png", 170, 90), (180, [255, 0, 0, 255]));
    }

    #[test]
    fn overrides_win_and_no_project_file_changes_nothing() {
        let d = Dir::new("over", Some(EFPROJ));
        fs::create_dir_all(d.0.join("web/icons")).unwrap();
        fs::write(d.0.join("web/manifest.webmanifest"), "own").unwrap();
        fs::write(d.0.join("web/icons/icon-192.png"), "own").unwrap();
        apply(&d.0, &d.0.join("dist"), "coin_dash").unwrap();
        assert!(!d.0.join("dist/manifest.webmanifest").exists());
        assert!(!d.0.join("dist/icons/icon-192.png").exists());
        assert!(d.0.join("dist/icons/icon-512.png").is_file());

        let d = Dir::new("none", None);
        let before = d.read("index.html");
        apply(&d.0, &d.0.join("dist"), "coin_dash").unwrap();
        assert_eq!(d.read("index.html"), before);
        assert!(!d.0.join("dist/manifest.webmanifest").exists());
    }

    #[test]
    fn a_bad_project_file_or_icon_fails_the_build() {
        let d = Dir::new("bad", Some("<Project>"));
        assert!(apply(&d.0, &d.0.join("dist"), "g").unwrap_err().to_string().contains("g.efproj"));
        let d = Dir::new("noicon", Some(&EFPROJ.replace("art.png", "missing.png")));
        assert!(apply(&d.0, &d.0.join("dist"), "g").unwrap_err().to_string().contains("missing.png"));
    }

    #[test]
    fn a_build_with_mods_registers_the_efmod_files() {
        let d = Dir::new("handlers", None);
        let out = d.0.join("dist");
        let manifest = out.join("manifest.webmanifest");
        fs::write(&manifest, "{\n    \"name\": \"g\"\n}\n").unwrap();
        handle_mod_files(&out).unwrap();
        assert!(!d.read("manifest.webmanifest").contains("file_handlers"), "no mods, no handler");
        fs::create_dir_all(out.join("mods")).unwrap();
        fs::write(out.join("mods/a-1.0.0.efmod"), b"x").unwrap();
        handle_mod_files(&out).unwrap();
        handle_mod_files(&out).unwrap();
        let text = d.read("manifest.webmanifest");
        assert_eq!(text.matches("\"file_handlers\"").count(), 1, "{text}");
        assert!(text.contains("\".efmod\"") && text.contains("\"name\": \"g\""), "{text}");
    }
}

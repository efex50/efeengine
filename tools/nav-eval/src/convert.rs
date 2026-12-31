//! Throwaway conversion of a baked `EvalMesh` into `efeengine_navigation::NavMesh` + `validate_mesh`.

use efeengine_navigation::{AgentProfile, NavGraphBuilder, NavMode, NavPoint, QPoint, Quantizer, TransitionSpec, validate_mesh};

use crate::types::{BakeSpec, EvalMesh};

/// Summary of converting a baker output into `efeengine_navigation::NavMesh`.
#[derive(Clone, Debug)]
pub struct ConversionReport {
    pub total_polys: usize,
    pub reversed_winding: bool,
    pub polys_added: usize,
    pub polys_rejected: usize,
    pub first_poly_err: Option<String>,
    pub portals_attempted: usize,
    pub portals_added: usize,
    pub portals_rejected: usize,
    pub first_portal_err: Option<String>,
    pub build_ok: bool,
    pub validate_ok: bool,
    pub final_err: Option<String>,
}

/// Convert `mesh` into `NavMesh` using `NavGraphBuilder`, optionally reversing polygon winding.
pub fn convert_and_validate(mesh: &EvalMesh, _spec: BakeSpec, reverse_winding: bool) -> ConversionReport {
    let mut rep = ConversionReport {
        total_polys: mesh.polys.len(),
        reversed_winding: reverse_winding,
        polys_added: 0,
        polys_rejected: 0,
        first_poly_err: None,
        portals_attempted: 0,
        portals_added: 0,
        portals_rejected: 0,
        first_portal_err: None,
        build_ok: false,
        validate_ok: false,
        final_err: None,
    };

    let profile = AgentProfile::ground_default();
    let mut builder = NavGraphBuilder::new(NavMode::Ground3D, profile);

    let quantizer = Quantizer::meters();
    let mut region_ids = Vec::with_capacity(mesh.polys.len());
    for (pi, poly) in mesh.polys.iter().enumerate() {
        let mut pts: Vec<NavPoint> = poly
            .iter()
            .map(|&vi| {
                let v = mesh.vertices[vi];
                let qp = QPoint::new(
                    (f64::from(v[0]) * 1024.0).round() as i32,
                    (f64::from(v[1]) * 1024.0).round() as i32,
                    (f64::from(v[2]) * 1024.0).round() as i32,
                );
                quantizer.dequantize_point(NavMode::Ground3D, qp)
            })
            .collect();
        if reverse_winding {
            pts.reverse();
        }
        // Remap Recast's DefaultWalkable (255) into efeengine's 0..32 range.
        let area = if mesh.areas[pi] == u8::MAX { 0 } else { mesh.areas[pi] % 32 };
        match builder.add_polygon(&pts, area) {
            Ok(id) => {
                rep.polys_added += 1;
                region_ids.push(Some(id));
            }
            Err(e) => {
                rep.polys_rejected += 1;
                if rep.first_poly_err.is_none() {
                    rep.first_poly_err = Some(format!("poly {pi}: {e:?}"));
                }
                region_ids.push(None);
            }
        }
    }

    // Connect reciprocal neighbor pairs once (`pi < ni`).
    for (pi, nbs) in mesh.neighbors.iter().enumerate() {
        let Some(id_a) = region_ids[pi] else { continue };
        for nb in nbs {
            let Some(ni) = *nb else { continue };
            if pi >= ni || ni >= region_ids.len() {
                continue;
            }
            let Some(id_b) = region_ids[ni] else { continue };
            rep.portals_attempted += 1;
            match builder.connect_both(id_a, id_b, TransitionSpec::shared_edge()) {
                Ok(()) => rep.portals_added += 1,
                Err(e) => {
                    rep.portals_rejected += 1;
                    if rep.first_portal_err.is_none() {
                        rep.first_portal_err = Some(format!("{pi}<->{ni}: {e:?}"));
                    }
                }
            }
        }
    }

    match builder.build() {
        Ok(nav) => {
            rep.build_ok = true;
            match validate_mesh(&nav) {
                Ok(()) => rep.validate_ok = true,
                Err(e) => rep.final_err = Some(format!("validate_mesh: {e:?}")),
            }
        }
        Err(e) => rep.final_err = Some(format!("build: {e:?}")),
    }
    rep
}

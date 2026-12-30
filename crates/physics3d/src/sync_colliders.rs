//! Step 5 of ECS -> Rapier sync: create or update dirty colliders without cloning `Collider3D`.

use std::collections::HashSet;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Affine3A;
use efeengine_core::prelude::{Parent, Transform3D};
use rapier3d::math::Pose;

use crate::components::Collider3D;
use crate::convert::{affine_bits, affine_to_pose_scale, normalize_quat, pose_to_rapier, transform_pose_bits};
use crate::error::Physics3DError;
use crate::hierarchy::LocalHierarchy;
use crate::records::{ColliderProps, ColliderRecord, InlineShape};
use crate::shapes::build_shape;
use crate::sync_index::{apply_collider_props, build_collider, set_parented_collider, update_collider_transform_count, validate_collider};
use crate::warnings::WarnKind;
use crate::world::Physics3D;

/// Synchronize all colliders in `dirty_colliders` against `hier` and `physics.body_records`.
pub(crate) fn sync_dirty_colliders(
    physics: &mut Physics3D,
    world: &World,
    hier: &LocalHierarchy,
    dirty_colliders: HashSet<Entity>,
    spec_changed_colliders: &HashSet<Entity>,
    invalid_bodies: &HashSet<Entity>,
    refresh_ancestors: &mut bool,
) {
    // 5. Create or update dirty colliders (borrowing `&Collider3D` only when needed — zero clones).
    let mut col_order: Vec<Entity> = dirty_colliders.into_iter().collect();
    col_order.sort_by_key(|e| e.id());
    for e in col_order {
        if world.get::<&Collider3D>(e).is_err() {
            continue;
        }
        let spec_changed = spec_changed_colliders.contains(&e);
        let maybe_t = world.get::<&Transform3D>(e).ok().map(|t| (transform_pose_bits(&t), true));
        let has_t = maybe_t.is_some();
        let local_bits = maybe_t.map(|(b, _)| b);
        let raw_parent = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
        if physics.parented_colliders.contains(&e) != raw_parent.is_some() {
            *refresh_ancestors = true;
        }
        set_parented_collider(physics, e, raw_parent);

        let old_has_t = physics.collider_records.get(&e).map(|r| r.has_transform).or_else(|| physics.skipped_colliders.get(&e).copied());
        if hier.is_invalid(e) || invalid_bodies.contains(&e) {
            if spec_changed {
                physics.pending_collider_updates.insert(e);
            }
            if !physics.collider_records.contains_key(&e) {
                update_collider_transform_count(physics, old_has_t, Some(has_t));
                physics.skipped_colliders.insert(e, has_t);
            } else if let Some(rec) = physics.collider_records.get_mut(&e) {
                rec.has_transform = has_t;
                update_collider_transform_count(physics, old_has_t, Some(has_t));
            }
            continue;
        }

        let owner_body = hier.find_owning_body(e, |cand| physics.body_records.contains_key(&cand));
        let (parent_body, attached_to_self, rapier_pose, pose_bits, scale) = match owner_body {
            Some(body_e) if body_e == e => {
                let body_world = hier.world_affine(e);
                let Ok((_, _, world_scale)) = affine_to_pose_scale(body_world) else {
                    if spec_changed {
                        physics.pending_collider_updates.insert(e);
                    }
                    physics.warnings.warn_once(
                        e,
                        WarnKind::ColliderPose,
                        &format!("Physics3D skipped entity {e:?} collider pose: invalid body transform"),
                    );
                    continue;
                };
                physics.warnings.clear(e, WarnKind::ColliderPose);
                (Some(body_e), true, Pose::IDENTITY, affine_bits(Affine3A::IDENTITY), world_scale)
            }
            Some(body_e) => {
                let body_world = hier.world_affine(body_e);
                let col_world = hier.world_affine(e);
                let (Ok((body_pos, body_rot, _)), Ok((col_pos, col_rot, col_scale))) =
                    (affine_to_pose_scale(body_world), affine_to_pose_scale(col_world))
                else {
                    if spec_changed {
                        physics.pending_collider_updates.insert(e);
                    }
                    physics.warnings.warn_once(
                        e,
                        WarnKind::ColliderPose,
                        &format!("Physics3D skipped entity {e:?} collider pose: invalid relative transform"),
                    );
                    continue;
                };
                let body_rot_inv = body_rot.inverse();
                let rel_pos = body_rot_inv * (col_pos - body_pos);
                let Ok(rel_rot) = normalize_quat(body_rot_inv * col_rot) else {
                    if spec_changed {
                        physics.pending_collider_updates.insert(e);
                    }
                    physics.warnings.warn_once(
                        e,
                        WarnKind::ColliderPose,
                        &format!("Physics3D skipped entity {e:?} collider pose: invalid relative rotation"),
                    );
                    continue;
                };
                physics.warnings.clear(e, WarnKind::ColliderPose);
                let rel_aff = Affine3A::from_rotation_translation(rel_rot, rel_pos);
                (Some(body_e), false, pose_to_rapier(rel_pos, rel_rot), affine_bits(rel_aff), col_scale)
            }
            None => {
                let world_aff = hier.world_affine(e);
                let (pos, rot, world_scale) = match affine_to_pose_scale(world_aff) {
                    Ok(p) => {
                        physics.warnings.clear(e, WarnKind::ColliderPose);
                        p
                    }
                    Err(err) => {
                        if spec_changed {
                            physics.pending_collider_updates.insert(e);
                        }
                        physics.warnings.warn_once(
                            e,
                            WarnKind::ColliderPose,
                            &format!("Physics3D skipped entity {e:?} collider pose: {err}"),
                        );
                        continue;
                    }
                };
                (None, false, pose_to_rapier(pos, rot), affine_bits(world_aff), world_scale)
            }
        };

        let parent_handle = parent_body.and_then(|be| physics.body_records.get(&be)).map(|r| r.handle);
        let is_existing = physics.collider_records.contains_key(&e);

        if is_existing {
            let (rec_handle, parent_changed, scale_changed, pose_changed, last_props, last_inline) = {
                let rec = &physics.collider_records[&e];
                let p_chg = rec.parent_body != parent_body;
                let s_chg = rec.last_scale != scale;
                // Do not compare `last_local_pose` on body-attached colliders so simulated body
                // motion never triggers redundant `set_position_wrt_parent` calls.
                let pose_chg = if parent_handle.is_some() {
                    rec.last_pose_bits != pose_bits
                } else {
                    rec.last_pose_bits != pose_bits || rec.last_local_pose != local_bits
                };
                (rec.handle, p_chg, s_chg, pose_chg, rec.last_props, rec.last_inline_shape)
            };

            let mut applied_props = last_props;
            let mut applied_inline = last_inline;
            let mut applied_scale = !scale_changed;
            let mut shape_rebuilt = false;

            if spec_changed || scale_changed {
                let Ok(spec) = world.get::<&Collider3D>(e) else { continue };
                if let Err(err) = validate_collider(&spec) {
                    physics.warnings.warn_once(
                        e,
                        WarnKind::Collider,
                        &format!("Physics3D ignored invalid Collider3D update on entity {e:?}: {err}"),
                    );
                    continue;
                }
                physics.warnings.clear(e, WarnKind::Collider);
                let cur_props = ColliderProps::from_collider(&spec);
                let cur_inline = InlineShape::from_shape(&spec.shape);
                let needs_shape = scale_changed || cur_inline.is_none() || cur_inline != last_inline;

                if needs_shape {
                    let built_shape = match build_shape(&spec.shape, scale) {
                        Ok(s) => {
                            physics.warnings.clear(e, WarnKind::ColliderShape);
                            s
                        }
                        Err(err) => {
                            physics.warnings.warn_once(
                                e,
                                WarnKind::ColliderShape,
                                &format!("Physics3D ignored invalid collider shape on entity {e:?}: {err}"),
                            );
                            continue;
                        }
                    };
                    if let Some(co) = physics.colliders.get_mut(rec_handle) {
                        co.set_shape(built_shape);
                        if cur_props != last_props || spec_changed {
                            apply_collider_props(co, &spec);
                        }
                    }
                    applied_inline = cur_inline;
                    applied_scale = true;
                    shape_rebuilt = true;
                } else if cur_props != last_props
                    && let Some(co) = physics.colliders.get_mut(rec_handle)
                {
                    apply_collider_props(co, &spec);
                }
                applied_props = cur_props;
                drop(spec);
            }

            if parent_changed {
                physics.colliders.set_parent(rec_handle, parent_handle, &mut physics.bodies);
                // Preserve cached pre-step `is_sensor` flag until `step_raw` finishes.
                let cached_sensor = physics.collider_entities.get(&rec_handle).map_or(applied_props.sensor, |&(_, _, s)| s);
                physics.collider_entities.insert(rec_handle, (e, parent_body, cached_sensor));
            }

            if (parent_changed || pose_changed || shape_rebuilt)
                && let Some(co) = physics.colliders.get_mut(rec_handle)
            {
                if parent_changed || pose_changed {
                    if parent_handle.is_some() {
                        co.set_position_wrt_parent(rapier_pose);
                    } else {
                        co.set_position(rapier_pose);
                    }
                }
                let world_pose = match parent_handle.and_then(|bh| physics.bodies.get(bh)) {
                    Some(rb) => *rb.position() * rapier_pose,
                    None => rapier_pose,
                };
                if parent_handle.is_some() && (parent_changed || pose_changed) {
                    co.set_position(world_pose);
                }
                let aabb = co.shape().compute_aabb(&world_pose);
                physics.broad_phase.set_aabb(&physics.integration_parameters, rec_handle, aabb);
            }

            if let Some(rec) = physics.collider_records.get_mut(&e) {
                rec.has_transform = has_t;
                rec.parent = raw_parent;
                rec.parent_body = parent_body;
                rec.attached_to_self = attached_to_self;
                rec.last_local_pose = local_bits;
                rec.last_pose_bits = pose_bits;
                if applied_scale {
                    rec.last_scale = scale;
                }
                rec.last_props = applied_props;
                rec.last_inline_shape = applied_inline;
            }
            update_collider_transform_count(physics, old_has_t, Some(has_t));
        } else {
            let Ok(spec) = world.get::<&Collider3D>(e) else { continue };
            let cur_props = ColliderProps::from_collider(&spec);
            let cur_inline = InlineShape::from_shape(&spec.shape);
            let mut collider = match build_collider(&spec, scale, rapier_pose) {
                Ok(c) => {
                    physics.warnings.clear(e, WarnKind::Collider);
                    physics.warnings.clear(e, WarnKind::ColliderShape);
                    c
                }
                Err(err) => {
                    let kind = match err {
                        Physics3DError::InvalidValue { .. } => WarnKind::Collider,
                        _ => WarnKind::ColliderShape,
                    };
                    if kind == WarnKind::ColliderShape {
                        physics.warnings.clear(e, WarnKind::Collider);
                    }
                    physics.warnings.warn_once(e, kind, &format!("Physics3D ignored invalid Collider3D on entity {e:?}: {err}"));
                    update_collider_transform_count(physics, old_has_t, Some(has_t));
                    physics.skipped_colliders.insert(e, has_t);
                    continue;
                }
            };
            drop(spec);
            physics.skipped_colliders.remove(&e);
            collider.user_data = u128::from(entity_to_bits(e));
            let handle = match parent_handle {
                Some(bh) => physics.colliders.insert_with_parent(collider, bh, &mut physics.bodies),
                None => physics.colliders.insert(collider),
            };
            if let Some(co) = physics.colliders.get(handle) {
                let aabb = co.compute_aabb();
                physics.broad_phase.set_aabb(&physics.integration_parameters, handle, aabb);
            }
            physics.collider_entities.insert(handle, (e, parent_body, cur_props.sensor));
            physics.collider_records.insert(
                e,
                ColliderRecord {
                    handle,
                    has_transform: has_t,
                    parent: raw_parent,
                    parent_body,
                    attached_to_self,
                    last_local_pose: local_bits,
                    last_pose_bits: pose_bits,
                    last_scale: scale,
                    last_props: cur_props,
                    last_inline_shape: cur_inline,
                },
            );
            update_collider_transform_count(physics, old_has_t, Some(has_t));
        }
    }
}

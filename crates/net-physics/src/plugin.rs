//! Engine plugins wiring authoritative physics capture and single-pass client presentation onto
//! an [`Engine`] that already has [`MultiplayerPlugin`](efeengine_multiplayer::MultiplayerPlugin).

#[cfg(any(feature = "dim2", feature = "dim3"))]
use crate::config::{NetPhysicsConfig, PhysicsNetMode};

/// Registered name of the server 2D pose capture system (`FixedUpdate`, `order::PHYSICS + 10`).
#[cfg(feature = "dim2")]
pub const CAPTURE_2D_SYSTEM: &str = "net_physics2d_capture";
/// Registered name of the client 2D pose presentation system (`PostUpdate`, `order::TRANSFORM - 1`).
#[cfg(feature = "dim2")]
pub const PRESENT_2D_SYSTEM: &str = "net_physics2d_present";
/// Registered name of the server 2D character-to-Transform sync system (`FixedUpdate`, `order::PHYSICS + 10`).
#[cfg(feature = "dim2")]
pub const CHAR_SERVER_SYNC_2D_SYSTEM: &str = "net_physics2d_char_server_sync";
/// Registered name of the client pre-receive 2D character snapshot system (`PreUpdate`, `NET_RECEIVE - 1`).
#[cfg(feature = "dim2")]
pub const CHAR_PRE_RECEIVE_2D_SYSTEM: &str = "net_physics2d_char_pre_receive";
/// Registered name of the client post-receive 2D character diff system (`FixedUpdate`, `NET_SIMULATE - 1`).
#[cfg(feature = "dim2")]
pub const CHAR_POST_RECEIVE_2D_SYSTEM: &str = "net_physics2d_char_post_receive";
/// Registered name of the client 2D character Transform sync system (`PostUpdate`, `order::TRANSFORM - 1`).
#[cfg(feature = "dim2")]
pub const CHAR_SYNC_2D_SYSTEM: &str = "net_physics2d_char_sync";
/// Registered name of the client 2D character offset apply system (`PostUpdate`, `order::TRANSFORM + 1`).
#[cfg(feature = "dim2")]
pub const CHAR_PRESENT_2D_SYSTEM: &str = "net_physics2d_char_present";

/// Registered name of the server 3D pose capture system (`FixedUpdate`, `order::PHYSICS + 10`).
#[cfg(feature = "dim3")]
pub const CAPTURE_3D_SYSTEM: &str = "net_physics3d_capture";
/// Registered name of the client 3D pose presentation system (`PostUpdate`, `order::TRANSFORM - 1`).
#[cfg(feature = "dim3")]
pub const PRESENT_3D_SYSTEM: &str = "net_physics3d_present";
/// Registered name of the server 3D character-to-Transform3D sync system (`FixedUpdate`, `order::PHYSICS + 10`).
#[cfg(feature = "dim3")]
pub const CHAR_SERVER_SYNC_3D_SYSTEM: &str = "net_physics3d_char_server_sync";
/// Registered name of the client pre-receive 3D character snapshot system (`PreUpdate`, `NET_RECEIVE - 1`).
#[cfg(feature = "dim3")]
pub const CHAR_PRE_RECEIVE_3D_SYSTEM: &str = "net_physics3d_char_pre_receive";
/// Registered name of the client post-receive 3D character diff system (`FixedUpdate`, `NET_SIMULATE - 1`).
#[cfg(feature = "dim3")]
pub const CHAR_POST_RECEIVE_3D_SYSTEM: &str = "net_physics3d_char_post_receive";
/// Registered name of the client 3D character Transform3D sync system (`PostUpdate`, `order::TRANSFORM - 1`).
#[cfg(feature = "dim3")]
pub const CHAR_SYNC_3D_SYSTEM: &str = "net_physics3d_char_sync";
/// Registered name of the client 3D character offset apply system (`PostUpdate`, `order::TRANSFORM + 1`).
#[cfg(feature = "dim3")]
pub const CHAR_PRESENT_3D_SYSTEM: &str = "net_physics3d_char_present";

/// `FixedUpdate` order for authoritative pose capture (after `order::PHYSICS`, before `NET_CAPTURE`).
pub const CAPTURE_ORDER: i32 = efeengine_core::engine::order::PHYSICS + 10;
/// `PostUpdate` order for pose presentation (immediately before `order::TRANSFORM`).
pub const PRESENT_ORDER: i32 = efeengine_core::engine::order::TRANSFORM - 1;
/// `PostUpdate` order for applying decaying character correction offsets (after `order::TRANSFORM`).
pub const CHARACTER_PRESENT_ORDER: i32 = efeengine_core::engine::order::TRANSFORM + 1;
/// `PreUpdate` order for snapshotting predicted character positions right before `NET_RECEIVE`.
pub const PRE_RECEIVE_ORDER: i32 = efeengine_multiplayer::NET_RECEIVE - 1;
/// `FixedUpdate` order for diffing predicted character positions after `PreUpdate`'s deferred
/// `NET_RECEIVE` task and strictly before `NET_SIMULATE`.
pub const POST_RECEIVE_ORDER: i32 = efeengine_multiplayer::NET_SIMULATE - 1;

/// Opt-in 2D multiplayer physics plugin.
///
/// Add this **after** `MultiplayerPlugin` (order relative to `Physics2DPlugin` does not matter).
/// Registers [`NetworkPose2d`](crate::NetworkPose2d) as `Replicate::INTERPOLATED` with
/// [`interpolate_pose_2d`](crate::interpolate_pose_2d). When
/// [`PhysicsNetMode::PredictLocalCharacter`](crate::PhysicsNetMode::PredictLocalCharacter) is
/// selected, also registers [`CharacterMotor2d`](crate::motor::dim2::CharacterMotor2d) as
/// `Replicate::PREDICTED.interpolated()` with
/// [`interpolate_motor_2d`](crate::motor::dim2::interpolate_motor_2d) and installs
/// [`CharacterPresenter2d`](crate::CharacterPresenter2d).
///
/// If no `MultiplayerPlugin` is installed (`Role` resource absent), logs a warning and installs
/// no systems so games without multiplayer pay nothing.
#[cfg(feature = "dim2")]
#[derive(Clone, Copy, Debug, Default)]
pub struct NetPhysics2dPlugin {
    /// Plugin configuration.
    pub config: NetPhysicsConfig,
}

#[cfg(feature = "dim2")]
impl NetPhysics2dPlugin {
    /// Create a plugin with the given configuration.
    pub fn new(config: NetPhysicsConfig) -> Self {
        Self { config }
    }

    /// Authoritative dynamic-body replication only.
    pub fn authoritative() -> Self {
        Self::new(NetPhysicsConfig::authoritative())
    }

    /// Authoritative replication plus local 2D static-world character prediction.
    pub fn predict_local_character() -> Self {
        Self::new(NetPhysicsConfig::predict_local_character())
    }
}

#[cfg(feature = "dim2")]
impl efeengine_core::engine::plugin::Plugin for NetPhysics2dPlugin {
    fn name(&self) -> &str {
        "efeengine-net-physics2d"
    }

    fn build(&self, engine: &mut efeengine_core::engine::Engine) {
        use efeengine_core::engine::schedule::Stage;
        use efeengine_multiplayer::{NetAppExt, Replicate, Replication, Role};
        use efeengine_physics2d::Physics2D;

        use crate::authority::dim2::{CaptureState2d, capture_poses_2d_with_state};
        use crate::motor::dim2::{CharacterMotor2d, interpolate_motor_2d};
        use crate::presentation::dim2::{CharacterPresenter2d, Warnings2d, present_poses_2d_with_warnings, sync_character_transforms_2d};
        use crate::replication::{NetworkPose2d, interpolate_pose_2d};
        use crate::static_world::dim2::StaticCollision2d;

        let Some(role) = engine.resources().get::<Role>().map(|r| *r) else {
            log::warn!("NetPhysics2dPlugin added without MultiplayerPlugin (no Role resource); skipping");
            return;
        };
        if let Err(err) = engine.replicate::<NetworkPose2d>(Replicate::INTERPOLATED) {
            log::error!("NetPhysics2dPlugin failed to replicate NetworkPose2d: {err}");
            return;
        }
        if let Some(rep) = engine.resources_mut().get_mut::<Replication>()
            && let Err(err) = rep.set_interpolator::<NetworkPose2d>(interpolate_pose_2d)
        {
            log::error!("NetPhysics2dPlugin failed to set NetworkPose2d interpolator: {err}");
            return;
        }

        let predict_char = self.config.mode == PhysicsNetMode::PredictLocalCharacter;
        if predict_char {
            if let Err(err) = engine.replicate::<CharacterMotor2d>(Replicate::PREDICTED.interpolated()) {
                log::error!("NetPhysics2dPlugin failed to replicate CharacterMotor2d: {err}");
                return;
            }
            if let Some(rep) = engine.resources_mut().get_mut::<Replication>()
                && let Err(err) = rep.set_interpolator::<CharacterMotor2d>(interpolate_motor_2d)
            {
                log::error!("NetPhysics2dPlugin failed to set CharacterMotor2d interpolator: {err}");
                return;
            }
        }

        let config = self.config;
        engine.insert_resource(config);
        match role {
            Role::Server => {
                engine.insert_resource(CaptureState2d::default());
                engine
                    .add_system(Stage::FixedUpdate, move |cx| {
                        let Some(mut state) = cx.resources.remove::<CaptureState2d>() else { return };
                        let physics = cx.resources.get::<Physics2D>();
                        capture_poses_2d_with_state(cx.world, physics.as_deref(), &config, &mut state);
                        drop(physics);
                        cx.resources.insert(state);
                    })
                    .order(CAPTURE_ORDER)
                    .name(CAPTURE_2D_SYSTEM);
                if predict_char {
                    engine
                        .add_system(Stage::FixedUpdate, |cx| {
                            let mut warnings = Warnings2d::default();
                            sync_character_transforms_2d(cx.world, &mut warnings, false);
                        })
                        .order(CAPTURE_ORDER)
                        .name(CHAR_SERVER_SYNC_2D_SYSTEM);
                }
            }
            Role::Client => {
                engine.insert_resource(Warnings2d::default());
                engine
                    .add_system(Stage::PostUpdate, |cx| {
                        let Some(mut warnings) = cx.resources.remove::<Warnings2d>() else { return };
                        present_poses_2d_with_warnings(cx.world, &mut warnings);
                        cx.resources.insert(warnings);
                    })
                    .order(PRESENT_ORDER)
                    .name(PRESENT_2D_SYSTEM);
                if predict_char {
                    engine.insert_resource(CharacterPresenter2d::default());
                    engine
                        .add_system(Stage::PreUpdate, |cx| {
                            let epoch = cx.resources.get::<StaticCollision2d>().as_deref().map(StaticCollision2d::geometry_epoch);
                            let Some(mut presenter) = cx.resources.remove::<CharacterPresenter2d>() else { return };
                            presenter.check_geometry_epoch(epoch);
                            presenter.snapshot_before_receive(cx.world);
                            cx.resources.insert(presenter);
                        })
                        .order(PRE_RECEIVE_ORDER)
                        .name(CHAR_PRE_RECEIVE_2D_SYSTEM);
                    engine
                        .add_system(Stage::FixedUpdate, move |cx| {
                            let epoch = cx.resources.get::<StaticCollision2d>().as_deref().map(StaticCollision2d::geometry_epoch);
                            let Some(mut presenter) = cx.resources.remove::<CharacterPresenter2d>() else { return };
                            presenter.check_geometry_epoch(epoch);
                            presenter.diff_after_receive(cx.world, &config);
                            cx.resources.insert(presenter);
                        })
                        .order(POST_RECEIVE_ORDER)
                        .name(CHAR_POST_RECEIVE_2D_SYSTEM);
                    engine
                        .add_system(Stage::PostUpdate, move |cx| {
                            // Covers 0-fixed-step frames so reconciliation diffs are still absorbed before presentation.
                            let epoch = cx.resources.get::<StaticCollision2d>().as_deref().map(StaticCollision2d::geometry_epoch);
                            if let Some(mut presenter) = cx.resources.remove::<CharacterPresenter2d>() {
                                presenter.check_geometry_epoch(epoch);
                                presenter.diff_after_receive(cx.world, &config);
                                cx.resources.insert(presenter);
                            }
                            let Some(mut warnings) = cx.resources.remove::<Warnings2d>() else { return };
                            sync_character_transforms_2d(cx.world, &mut warnings, true);
                            cx.resources.insert(warnings);
                        })
                        .order(PRESENT_ORDER)
                        .name(CHAR_SYNC_2D_SYSTEM);
                    engine
                        .add_system(Stage::PostUpdate, move |cx| {
                            let dt = cx.time.delta();
                            let epoch = cx.resources.get::<StaticCollision2d>().as_deref().map(StaticCollision2d::geometry_epoch);
                            let Some(mut presenter) = cx.resources.remove::<CharacterPresenter2d>() else { return };
                            presenter.check_geometry_epoch(epoch);
                            presenter.decay_and_apply(cx.world, dt, &config);
                            cx.resources.insert(presenter);
                        })
                        .order(CHARACTER_PRESENT_ORDER)
                        .name(CHAR_PRESENT_2D_SYSTEM);
                }
            }
        }
    }
}

/// Opt-in 3D multiplayer physics plugin.
///
/// Add this **after** `MultiplayerPlugin` (order relative to `Physics3DPlugin` does not matter).
/// Registers [`NetworkPose3d`](crate::NetworkPose3d) as `Replicate::INTERPOLATED` with
/// [`interpolate_pose_3d`](crate::interpolate_pose_3d). When
/// [`PhysicsNetMode::PredictLocalCharacter`](crate::PhysicsNetMode::PredictLocalCharacter) is
/// selected, also registers [`CharacterMotor3d`](crate::motor::dim3::CharacterMotor3d) as
/// `Replicate::PREDICTED.interpolated()` with
/// [`interpolate_motor_3d`](crate::motor::dim3::interpolate_motor_3d) and installs
/// [`CharacterPresenter3d`](crate::CharacterPresenter3d).
///
/// If no `MultiplayerPlugin` is installed (`Role` resource absent), logs a warning and installs
/// no systems so games without multiplayer pay nothing.
#[cfg(feature = "dim3")]
#[derive(Clone, Copy, Debug, Default)]
pub struct NetPhysics3dPlugin {
    /// Plugin configuration.
    pub config: NetPhysicsConfig,
}

#[cfg(feature = "dim3")]
impl NetPhysics3dPlugin {
    /// Create a plugin with the given configuration.
    pub fn new(config: NetPhysicsConfig) -> Self {
        Self { config }
    }

    /// Authoritative dynamic-body replication only.
    pub fn authoritative() -> Self {
        Self::new(NetPhysicsConfig::authoritative())
    }

    /// Authoritative replication plus local 3D static-world character prediction.
    pub fn predict_local_character() -> Self {
        Self::new(NetPhysicsConfig::predict_local_character())
    }
}

#[cfg(feature = "dim3")]
impl efeengine_core::engine::plugin::Plugin for NetPhysics3dPlugin {
    fn name(&self) -> &str {
        "efeengine-net-physics3d"
    }

    fn build(&self, engine: &mut efeengine_core::engine::Engine) {
        use efeengine_core::engine::schedule::Stage;
        use efeengine_multiplayer::{NetAppExt, Replicate, Replication, Role};
        use efeengine_physics3d::Physics3D;

        use crate::authority::dim3::{CaptureState3d, capture_poses_3d_with_state};
        use crate::motor::dim3::{CharacterMotor3d, interpolate_motor_3d};
        use crate::presentation::dim3::{CharacterPresenter3d, Warnings3d, present_poses_3d_with_warnings, sync_character_transforms_3d};
        use crate::replication::{NetworkPose3d, interpolate_pose_3d};
        use crate::static_world::dim3::StaticCollision3d;

        let Some(role) = engine.resources().get::<Role>().map(|r| *r) else {
            log::warn!("NetPhysics3dPlugin added without MultiplayerPlugin (no Role resource); skipping");
            return;
        };
        if let Err(err) = engine.replicate::<NetworkPose3d>(Replicate::INTERPOLATED) {
            log::error!("NetPhysics3dPlugin failed to replicate NetworkPose3d: {err}");
            return;
        }
        if let Some(rep) = engine.resources_mut().get_mut::<Replication>()
            && let Err(err) = rep.set_interpolator::<NetworkPose3d>(interpolate_pose_3d)
        {
            log::error!("NetPhysics3dPlugin failed to set NetworkPose3d interpolator: {err}");
            return;
        }

        let predict_char = self.config.mode == PhysicsNetMode::PredictLocalCharacter;
        if predict_char {
            if let Err(err) = engine.replicate::<CharacterMotor3d>(Replicate::PREDICTED.interpolated()) {
                log::error!("NetPhysics3dPlugin failed to replicate CharacterMotor3d: {err}");
                return;
            }
            if let Some(rep) = engine.resources_mut().get_mut::<Replication>()
                && let Err(err) = rep.set_interpolator::<CharacterMotor3d>(interpolate_motor_3d)
            {
                log::error!("NetPhysics3dPlugin failed to set CharacterMotor3d interpolator: {err}");
                return;
            }
        }

        let config = self.config;
        engine.insert_resource(config);
        match role {
            Role::Server => {
                engine.insert_resource(CaptureState3d::default());
                engine
                    .add_system(Stage::FixedUpdate, move |cx| {
                        let Some(mut state) = cx.resources.remove::<CaptureState3d>() else { return };
                        let physics = cx.resources.get::<Physics3D>();
                        capture_poses_3d_with_state(cx.world, physics.as_deref(), &config, &mut state);
                        drop(physics);
                        cx.resources.insert(state);
                    })
                    .order(CAPTURE_ORDER)
                    .name(CAPTURE_3D_SYSTEM);
                if predict_char {
                    engine
                        .add_system(Stage::FixedUpdate, |cx| {
                            let mut warnings = Warnings3d::default();
                            sync_character_transforms_3d(cx.world, &mut warnings, false);
                        })
                        .order(CAPTURE_ORDER)
                        .name(CHAR_SERVER_SYNC_3D_SYSTEM);
                }
            }
            Role::Client => {
                engine.insert_resource(Warnings3d::default());
                engine
                    .add_system(Stage::PostUpdate, |cx| {
                        let Some(mut warnings) = cx.resources.remove::<Warnings3d>() else { return };
                        present_poses_3d_with_warnings(cx.world, &mut warnings);
                        cx.resources.insert(warnings);
                    })
                    .order(PRESENT_ORDER)
                    .name(PRESENT_3D_SYSTEM);
                if predict_char {
                    engine.insert_resource(CharacterPresenter3d::default());
                    engine
                        .add_system(Stage::PreUpdate, |cx| {
                            let epoch = cx.resources.get::<StaticCollision3d>().as_deref().map(StaticCollision3d::geometry_epoch);
                            let Some(mut presenter) = cx.resources.remove::<CharacterPresenter3d>() else { return };
                            presenter.check_geometry_epoch(epoch);
                            presenter.snapshot_before_receive(cx.world);
                            cx.resources.insert(presenter);
                        })
                        .order(PRE_RECEIVE_ORDER)
                        .name(CHAR_PRE_RECEIVE_3D_SYSTEM);
                    engine
                        .add_system(Stage::FixedUpdate, move |cx| {
                            let epoch = cx.resources.get::<StaticCollision3d>().as_deref().map(StaticCollision3d::geometry_epoch);
                            let Some(mut presenter) = cx.resources.remove::<CharacterPresenter3d>() else { return };
                            presenter.check_geometry_epoch(epoch);
                            presenter.diff_after_receive(cx.world, &config);
                            cx.resources.insert(presenter);
                        })
                        .order(POST_RECEIVE_ORDER)
                        .name(CHAR_POST_RECEIVE_3D_SYSTEM);
                    engine
                        .add_system(Stage::PostUpdate, move |cx| {
                            // Covers 0-fixed-step frames so reconciliation diffs are still absorbed before presentation.
                            let epoch = cx.resources.get::<StaticCollision3d>().as_deref().map(StaticCollision3d::geometry_epoch);
                            if let Some(mut presenter) = cx.resources.remove::<CharacterPresenter3d>() {
                                presenter.check_geometry_epoch(epoch);
                                presenter.diff_after_receive(cx.world, &config);
                                cx.resources.insert(presenter);
                            }
                            let Some(mut warnings) = cx.resources.remove::<Warnings3d>() else { return };
                            sync_character_transforms_3d(cx.world, &mut warnings, true);
                            cx.resources.insert(warnings);
                        })
                        .order(PRESENT_ORDER)
                        .name(CHAR_SYNC_3D_SYSTEM);
                    engine
                        .add_system(Stage::PostUpdate, move |cx| {
                            let dt = cx.time.delta();
                            let epoch = cx.resources.get::<StaticCollision3d>().as_deref().map(StaticCollision3d::geometry_epoch);
                            let Some(mut presenter) = cx.resources.remove::<CharacterPresenter3d>() else { return };
                            presenter.check_geometry_epoch(epoch);
                            presenter.decay_and_apply(cx.world, dt, &config);
                            cx.resources.insert(presenter);
                        })
                        .order(CHARACTER_PRESENT_ORDER)
                        .name(CHAR_PRESENT_3D_SYSTEM);
                }
            }
        }
    }
}

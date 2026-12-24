//! The sound setting survives a restart.

use std::path::Path;
use std::sync::Arc;

use efeengine_platform::fs::{Backend, Capabilities, MemoryAssets, MemoryStorage, Mounts, Persistence, native::DirStorage};
use efeengine_storage::{StoragePlugin, StorageStatus};
use efeengine_ui::UiTest;
use ruin_blade::settings::Settings;
use ruin_blade::{setup, ui};

fn start(dir: &Path) -> UiTest {
    let mounts = Mounts {
        assets: Arc::new(MemoryAssets::new([])),
        cache: Arc::new(MemoryStorage::new()),
        user: Arc::new(DirStorage::new(dir.to_path_buf()).expect("user store")),
        capabilities: Capabilities {
            backend: Backend::Native,
            persistence: Persistence::NativeDisk,
            offline_bundle: true,
            eviction_protected: false,
        },
    };
    let mut t = UiTest::new(|e| {
        e.add_plugin(StoragePlugin::with_mounts(mounts)).expect("storage");
        setup(e);
        ui::setup(e, false);
    });
    settle(&mut t);
    t
}

fn settle(t: &mut UiTest) {
    for _ in 0..2000 {
        t.step(2);
        let done = {
            let status = t.resource::<StorageStatus>();
            status.is_ready() && status.pending() == 0
        };
        if done {
            t.step(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("storage did not settle");
}

#[test]
fn sound_setting_survives_a_restart() {
    let dir = std::env::temp_dir().join(format!("ruin-blade-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let mut t = start(&dir);
    assert!(t.resource::<Settings>().sound, "sound is on by default");
    t.click("main_menu/sound");
    settle(&mut t);
    assert!(!t.resource::<Settings>().sound);
    drop(t);

    let mut t = start(&dir);
    assert!(!t.resource::<Settings>().sound, "the saved value is loaded");
    t.click("main_menu/sound");
    settle(&mut t);
    drop(t);

    assert!(start(&dir).resource::<Settings>().sound);
    std::fs::remove_dir_all(&dir).unwrap();
}

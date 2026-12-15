//! Пакетная обработка: файлы создаются, детерминированы по seed, видео пропускаются.

use std::path::PathBuf;

use glitch_studio::batch::{batch_seed, export_images};
use glitch_studio::core::frame::Frame;
use glitch_studio::core::media;
use glitch_studio::core::pipeline::Pipeline;
use glitch_studio::core::registry::Registry;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "glitch-studio-batch-{}-{tag}-{}",
        std::process::id(),
        batch_seed(7, 3)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn source_frame() -> Frame {
    let mut f = Frame::new(32, 24);
    for y in 0..24 {
        for x in 0..32 {
            f.set(
                x as i64,
                y as i64,
                [(x * 7 % 256) as u8, (y * 11 % 256) as u8, 90, 255],
            );
        }
    }
    f
}

fn pipeline(seed: u64, registry: &Registry) -> Pipeline {
    let mut p = Pipeline::with_defaults(seed, registry);
    for entry in &mut p.stack {
        entry.enabled = entry.id == "rgb_split";
        entry.mix = 1.0;
    }
    p
}

#[test]
fn batch_exports_each_photo_with_its_own_seed() {
    let root = temp_dir("export");
    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let frame = source_frame();
    let mut paths = Vec::new();
    for name in ["a.png", "b.png"] {
        let path = src_dir.join(name);
        media::save(&frame, &path, 95).unwrap();
        paths.push(path);
    }
    // Видео не должно попасть в пакет — достаточно фиктивного расширения.
    let fake_video = src_dir.join("skip.mp4");
    std::fs::write(&fake_video, b"not a video").unwrap();
    paths.push(fake_video);

    let registry = Registry::new();
    let out = root.join("out");
    let n = export_images(&paths, &pipeline(42, &registry), &registry, &out, 95).unwrap();
    assert_eq!(n, 2);
    let first = out.join("a_gs000.png");
    let second = out.join("b_gs001.png");
    assert!(first.exists() && second.exists());
    assert_ne!(
        std::fs::read(&first).unwrap(),
        std::fs::read(&second).unwrap(),
        "разные seed должны давать разные глитчи"
    );

    let again = root.join("again");
    export_images(&paths, &pipeline(42, &registry), &registry, &again, 95).unwrap();
    assert_eq!(
        std::fs::read(&first).unwrap(),
        std::fs::read(again.join("a_gs000.png")).unwrap(),
        "одинаковый seed должен давать побайтово одинаковый результат"
    );

    std::fs::remove_dir_all(&root).unwrap();
}

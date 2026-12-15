//! Пакетная обработка фото из библиотеки одним стеком эффектов.
//!
//! Каждая картинка получает собственный seed (базовый + номер), поэтому
//! серия выглядит как набор разных глитчей, а не как один и тот же результат.
//! Видео пропускаются: для них нужен отдельный путь через ffmpeg.

use std::path::{Path, PathBuf};

use crate::core::error::{GlitchError, Result};
use crate::core::media;
use crate::core::pipeline::Pipeline;
use crate::core::registry::Registry;

/// Seed i-го фото в пакете. `wrapping_add` — при переполнении не паникуем.
pub fn batch_seed(base: u64, index: usize) -> u64 {
    base.wrapping_add(index as u64)
}

/// Обрабатывает список файлов и складывает результаты в `dir`.
/// Возвращает число успешно сохранённых файлов; битые/неподдерживаемые
/// источники тихо пропускаются, чтобы один плохой файл не срывал всю серию.
pub fn export_images(
    paths: &[PathBuf],
    pipeline: &Pipeline,
    registry: &Registry,
    dir: &Path,
    quality: u8,
) -> Result<usize> {
    std::fs::create_dir_all(dir).map_err(|source| GlitchError::IoWrite {
        path: dir.to_path_buf(),
        source,
    })?;

    let mut saved = 0usize;
    for (index, path) in paths.iter().enumerate() {
        let ext = media::ext_of(path).unwrap_or_default();
        if media::is_video_ext(&ext) {
            continue;
        }
        let Ok(source) = media::load(path) else {
            continue;
        };

        let mut job = pipeline.clone();
        job.seed = batch_seed(pipeline.seed, index);
        let Ok(out) = job.apply(&source, registry, &[]) else {
            continue;
        };

        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("photo");
        let dst = dir.join(format!("{stem}_gs{index:03}.{ext}"));
        if media::save(&out, &dst, quality).is_ok() {
            saved += 1;
        }
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_are_stable_and_unique() {
        assert_eq!(batch_seed(42, 0), 42);
        assert_eq!(batch_seed(42, 5), 47);
        assert_eq!(batch_seed(u64::MAX, 1), 0);
        assert_ne!(batch_seed(7, 1), batch_seed(7, 2));
    }
}

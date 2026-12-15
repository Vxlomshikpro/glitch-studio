//! Декодирование видео в сырые RGBA-кадры через пайп ffmpeg.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

use crate::core::error::{GlitchError, Result};
use crate::core::frame::Frame;

use super::probe::{MediaInfo, MediaKind};
use super::unique_temp_path;

/// Потоковый декодер: ffmpeg пишет rawvideo rgba в stdout, мы читаем по кадру.
///
/// stderr уводится в временный файл, а не в пайп: иначе на длинном видео
/// ffmpeg заполнит буфер пайпа и заблокируется на записи, а мы — на чтении кадров.
pub struct VideoDecoder {
    child: Child,
    stdout: BufReader<ChildStdout>,
    width: u32,
    height: u32,
    frame_bytes: usize,
    /// Переиспользуемый буфер: на 4K один кадр — 33 МБ, выделять его заново
    /// на каждом кадре экспорта дороже, чем само применение эффектов.
    buf: Vec<u8>,
    frames_read: u64,
    finished: bool,
    stderr_path: PathBuf,
}

impl VideoDecoder {
    /// Запускает ffmpeg, декодирующий файл в rawvideo rgba на stdout.
    pub fn open(path: &Path, info: &MediaInfo) -> Result<Self> {
        Self::open_with(path, info, None)
    }

    /// Декодирует сразу в нужный размер: масштаб делает ffmpeg до записи в пайп.
    /// Для экспорта с уменьшением это убирает и лишние байты в пайпе, и
    /// ресайз каждого кадра на стороне Rust.
    pub fn open_scaled(path: &Path, info: &MediaInfo, width: u32, height: u32) -> Result<Self> {
        Self::open_with(path, info, Some((width.max(1), height.max(1))))
    }

    fn open_with(path: &Path, info: &MediaInfo, scale: Option<(u32, u32)>) -> Result<Self> {
        if info.kind != MediaKind::Video {
            return Err(GlitchError::other("VideoDecoder: файл не является видео"));
        }
        let (width, height) = scale.unwrap_or((info.width, info.height));
        let frame_bytes = frame_bytes(width, height)
            .ok_or_else(|| GlitchError::other("VideoDecoder: некорректные размеры кадра"))?;

        let stderr_path = unique_temp_path("dec");
        let stderr_file = File::create(&stderr_path).map_err(|source| GlitchError::IoWrite {
            path: stderr_path.clone(),
            source,
        })?;

        let mut cmd = Command::new(crate::video::bundled::tool_path("ffmpeg"));
        cmd.args(["-v", "error", "-noautorotate", "-i"])
            .arg(path);
        if let Some((w, h)) = scale {
            cmd.args(["-vf", &format!("scale={w}:{h}:flags=neighbor")]);
        }
        let mut child = cmd
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr_file))
            .spawn()
            .map_err(|source| spawn_error(path, source))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| GlitchError::other("ffmpeg: не удалось получить stdout"))?;

        Ok(Self {
            child,
            stdout: BufReader::new(stdout),
            width,
            height,
            frame_bytes,
            buf: Vec::with_capacity(frame_bytes),
            frames_read: 0,
            finished: false,
            stderr_path,
        })
    }

    /// Следующий кадр в порядке потока или `None` на конце файла.
    /// Короткое чтение (обрезанный последний кадр) — это конец потока, не ошибка.
    pub fn read_frame(&mut self) -> Result<Option<Frame>> {
        if self.finished {
            return Ok(None);
        }
        let mut buf = std::mem::take(&mut self.buf);
        buf.resize(self.frame_bytes, 0);
        match self.stdout.read_exact(&mut buf) {
            Ok(()) => {
                self.frames_read += 1;
                Frame::from_rgba(self.width, self.height, buf)
                    .map(Some)
                    .ok_or(GlitchError::BufferSize {
                        expected: self.frame_bytes,
                        got: 0,
                    })
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.buf = buf;
                self.finished = true;
                self.check_exit()?;
                Ok(None)
            }
            Err(source) => {
                self.buf = buf;
                Err(GlitchError::IoRead {
                    path: self.stderr_path.clone(),
                    source,
                })
            }
        }
    }

    /// Возвращает буфер кадра в декодер: следующий `read_frame` переиспользует
    /// ту же аллокацию. Можно возвращать только буфер кадра, прочитанного из
    /// этого декодера, и только когда кадр больше никому не нужен.
    pub fn recycle(&mut self, buf: Vec<u8>) {
        if buf.capacity() >= self.frame_bytes {
            self.buf = buf;
        }
    }

    /// Если ffmpeg упал, не отдав ни одного кадра, — это ошибка, а не пустое видео.
    fn check_exit(&mut self) -> Result<()> {
        let status = self.child.wait().map_err(|source| GlitchError::IoRead {
            path: self.stderr_path.clone(),
            source,
        })?;
        if !status.success() && self.frames_read == 0 {
            let stderr = std::fs::read_to_string(&self.stderr_path).unwrap_or_default();
            return Err(GlitchError::Ffmpeg {
                code: status.code().unwrap_or(-1),
                stderr: stderr.trim().to_string(),
            });
        }
        Ok(())
    }

    /// Убивает дочерний ffmpeg. Вызывается автоматически из `Drop`.
    pub fn stop(&mut self) {
        if !self.finished {
            match self.child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                }
            }
            self.finished = true;
        }
        let _ = std::fs::remove_file(&self.stderr_path);
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Один кадр из середины видео — для превью в библиотеке.
/// `None`, если файл не декодируется (битый, пустой, не видео).
pub fn grab_frame_at(path: &Path, seconds: f64) -> Result<Option<Frame>> {
    // Отсутствие ffmpeg — это не «битый файл», а сломанное окружение: отдаём ошибку.
    if !super::probe::ffmpeg_available() {
        return Err(GlitchError::FfmpegMissing);
    }
    let info = match super::probe::probe(path) {
        Ok(i) => i,
        Err(_) => return Ok(None),
    };
    if info.kind != MediaKind::Video {
        return Ok(None);
    }
    let bytes = match frame_bytes(info.width, info.height) {
        Some(n) => n,
        None => return Ok(None),
    };

    let t = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };

    // `output()` читает stdout и stderr параллельно — дедлока на stderr не будет.
    let out = match Command::new(crate::video::bundled::tool_path("ffmpeg"))
        .args(["-v", "error", "-noautorotate", "-ss"])
        .arg(format!("{t:.3}"))
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) => o,
        Err(_) => return Ok(None),
    };

    if !out.status.success() || out.stdout.len() < bytes {
        return Ok(None);
    }
    let data = out.stdout[..bytes].to_vec();
    Ok(Frame::from_rgba(info.width, info.height, data))
}

fn frame_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
}

fn spawn_error(path: &Path, source: std::io::Error) -> GlitchError {
    if source.kind() == std::io::ErrorKind::NotFound {
        GlitchError::FfmpegMissing
    } else {
        GlitchError::IoRead {
            path: path.to_path_buf(),
            source,
        }
    }
}

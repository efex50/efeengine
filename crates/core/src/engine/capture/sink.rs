//! The files of a capture: a video through an `ffmpeg` child process, and a 16-bit WAV.

// Raw frames stream into the child's stdin, so its `std` handle types stay.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

use efeengine_platform::{fs::native as fs, process};
use serde::Serialize;

const SILENT: &str = "video_silent.mp4";
const VIDEO: &str = "video.mp4";
const AUDIO: &str = "audio.wav";

fn ffmpeg() -> Command {
    let mut c = process::command("ffmpeg".as_ref());
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]);
    c
}

/// Raw frames piped into `ffmpeg`.
pub(super) struct VideoSink {
    child: Child,
    stdin: Option<ChildStdin>,
    dir: PathBuf,
    size: (u32, u32),
}

impl VideoSink {
    pub fn start(dir: &Path, size: (u32, u32), fps: u32) -> Result<Self, String> {
        let mut child = ffmpeg()
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", size.0, size.1), "-r", &fps.to_string(), "-i", "-"])
            // yuv420p needs even sides
            .args(["-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", "-pix_fmt", "yuv420p"])
            .arg(dir.join(SILENT))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("video capture needs `ffmpeg` on the PATH: {e}"))?;
        let stdin = child.stdin.take();
        Ok(Self { child, stdin, dir: dir.to_owned(), size })
    }

    pub fn frame(&mut self, size: (u32, u32), rgba: &[u8]) -> Result<(), String> {
        if size != self.size {
            return Err(format!("the render size changed from {:?} to {size:?} during a video capture", self.size));
        }
        let pipe = self.stdin.as_mut().ok_or("the video is finished")?;
        pipe.write_all(rgba).map_err(|e| format!("ffmpeg stopped reading frames: {e}"))
    }

    /// Finish the encoder and add `audio` (a file in the capture directory). Returns the file name.
    pub fn finish(mut self, audio: Option<&str>) -> Result<String, String> {
        drop(self.stdin.take());
        let status = self.child.wait().map_err(|e| format!("ffmpeg: {e}"))?;
        if !status.success() {
            return Err(format!("ffmpeg could not encode the video ({status})"));
        }
        let (silent, out) = (self.dir.join(SILENT), self.dir.join(VIDEO));
        match audio {
            None => fs::rename(&silent, &out).map_err(|e| format!("cannot write {}: {e}", out.display()))?,
            Some(audio) => {
                let status = ffmpeg()
                    .arg("-i")
                    .arg(&silent)
                    .arg("-i")
                    .arg(self.dir.join(audio))
                    .args(["-c:v", "copy", "-c:a", "aac", "-b:a", "192k"])
                    .arg(&out)
                    .status()
                    .map_err(|e| format!("ffmpeg: {e}"))?;
                if !status.success() {
                    return Err(format!("ffmpeg could not add the sound ({status})"));
                }
                let _ = fs::remove_file(&silent);
            }
        }
        Ok(VIDEO.into())
    }
}

impl Drop for VideoSink {
    /// An aborted capture must not leave an encoder behind (after `finish` this does nothing).
    fn drop(&mut self) {
        if self.stdin.take().is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// The recorded sound in numbers, so silence is visible without listening. Levels are linear, 1.0 =
/// full scale.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AudioReport {
    pub file: String,
    pub seconds: f64,
    /// Above 1.0 the mix clips.
    pub peak: f32,
    /// RMS level of every second.
    pub rms_per_second: Vec<f32>,
}

pub(super) struct WavSink {
    rate: u32,
    samples: Vec<f32>,
}

impl WavSink {
    pub fn new(rate: u32) -> Self {
        Self { rate, samples: Vec::new() }
    }

    pub fn push(&mut self, stereo: &[f32]) {
        self.samples.extend_from_slice(stereo);
    }

    fn report(&self) -> AudioReport {
        let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
        AudioReport {
            file: AUDIO.into(),
            seconds: self.samples.len() as f64 / 2.0 / self.rate as f64,
            peak: self.samples.iter().fold(0.0, |m, x| m.max(x.abs())),
            rms_per_second: self.samples.chunks(self.rate as usize * 2).map(rms).collect(),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let data = self.samples.len() as u32 * 2;
        let mut out = Vec::with_capacity(44 + data as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&2u16.to_le_bytes()); // stereo
        out.extend_from_slice(&self.rate.to_le_bytes());
        out.extend_from_slice(&(self.rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data.to_le_bytes());
        for s in &self.samples {
            out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
        }
        out
    }

    pub fn finish(self, dir: &Path) -> Result<AudioReport, String> {
        let path = dir.join(AUDIO);
        fs::write_atomic(&path, &self.encode()).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(self.report())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_bytes_and_levels() {
        let mut w = WavSink::new(4);
        w.push(&[0.5; 8]); // one second
        w.push(&[-2.0, 2.0]); // clips
        let r = w.report();
        assert_eq!((r.seconds, r.peak, r.rms_per_second), (1.25, 2.0, vec![0.5, 2.0]));
        let b = w.encode();
        assert_eq!((b.len(), &b[..4], &b[8..16]), (44 + 20, &b"RIFF"[..], &b"WAVEfmt "[..]));
        assert_eq!(b[40..44], 20u32.to_le_bytes());
        assert_eq!((&b[60..62], &b[62..64]), (&(-32767i16).to_le_bytes()[..], &32767i16.to_le_bytes()[..]));
    }
}

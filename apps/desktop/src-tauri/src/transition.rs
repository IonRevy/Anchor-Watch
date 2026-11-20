//! How one scene takes another's place on the Studio's program: at once, by fading, by
//! fading through a color, or under a cover (an image or a video file shown over the
//! canvas while the scenes change beneath it).
//!
//! What is chosen is part of the Studio's settings ([`Transition`]). The program's
//! pipeline asks [`stage`] what to draw at each moment of a switch, and the canvas draws
//! it (`aw_canvas::Over`), so a stream and a recording show the transition as the
//! preview does. A [`Cover`] reads the chosen file on a thread of its own: an image once,
//! a video picture by picture when it is played. A video's sound is not played, and its
//! pictures count as solid (Windows' decoders give no alpha).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use aw_capture::gpu::Gpu;
use aw_encode::mf::MediaFoundation;
use aw_file::{FileReader, VideoFrame};
use serde::{Deserialize, Serialize};

/// A fade, a color fade and a cover image last at least and at most this long.
const MS: (u32, u32) = (50, 10_000);
/// A cover image's longer side, at most: larger ones are made smaller when read.
const IMAGE_MAX: u32 = 3840;
/// A cover video longer than this is not played to its end.
const VIDEO_MAX: Duration = Duration::from_secs(30);
/// The share of a cover image's time it takes to come, and to go.
const IMAGE_FADE: f32 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// A cut.
    Instant,
    #[default]
    Fade,
    /// Out to a color, then in from it.
    Color,
    /// A file shown over the canvas while the scene changes under it.
    Cover,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Transition {
    pub kind: Kind,
    /// How long a fade, a color fade or a cover image takes, in milliseconds. A cover
    /// video takes as long as it is.
    pub ms: u32,
    /// A color fade's color (`#rrggbb`).
    pub color: String,
    /// The cover's file; empty: none chosen.
    pub cover: String,
    /// How far into the cover's time the scene changes under it, 0 to 1.
    pub cut: f32,
}

impl Default for Transition {
    fn default() -> Self {
        Self {
            kind: Kind::Fade,
            ms: 300,
            color: "#000000".into(),
            cover: String::new(),
            cut: 0.5,
        }
    }
}

/// A switch from one scene to another, as it will be drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Plan {
    Fade {
        length: Duration,
    },
    Color {
        length: Duration,
        rgb: [f32; 3],
    },
    /// `fade`: the share of the time the cover takes to come and to go (none: it is
    /// there whole from the first picture to the last). `alpha`: it has see-through
    /// parts of its own.
    Cover {
        length: Duration,
        cut: f32,
        fade: f32,
        alpha: bool,
    },
}

/// What a cover's file turned out to be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CoverKind {
    Image,
    Video { length: Duration },
}

impl Transition {
    fn length(&self) -> Duration {
        Duration::from_millis(self.ms.clamp(MS.0, MS.1) as u64)
    }

    /// How a switch is drawn with these settings; None: at once. `cover` is what the
    /// cover's file is, once it has been read.
    pub fn plan(&self, cover: Option<CoverKind>) -> Option<Plan> {
        let cut = if self.cut.is_finite() {
            self.cut.clamp(0.0, 1.0)
        } else {
            0.5
        };
        match (self.kind, cover) {
            (Kind::Instant, _) => None,
            (Kind::Fade, _) => Some(Plan::Fade {
                length: self.length(),
            }),
            (Kind::Color, _) => Some(Plan::Color {
                length: self.length(),
                rgb: aw_canvas::parse_color(&self.color).unwrap_or([0.0; 3]),
            }),
            // A cover that is not there (none chosen, not read yet, or not readable).
            (Kind::Cover, None) => None,
            (Kind::Cover, Some(CoverKind::Image)) => Some(Plan::Cover {
                length: self.length(),
                // Under the cover while it is whole, not while it comes or goes.
                cut: cut.clamp(IMAGE_FADE, 1.0 - IMAGE_FADE),
                fade: IMAGE_FADE,
                alpha: true,
            }),
            (Kind::Cover, Some(CoverKind::Video { length })) => Some(Plan::Cover {
                length: length.clamp(Duration::from_millis(MS.0 as u64), VIDEO_MAX),
                cut,
                fade: 0.0,
                alpha: false,
            }),
        }
    }
}

/// What is on the canvas at one moment of a switch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage {
    /// The scene underneath is the new one already.
    pub new_under: bool,
    /// The new scene over the old, this strong (0 to 1).
    pub scene: Option<f32>,
    pub color: Option<([f32; 3], f32)>,
    /// The cover, this strong, and whether its own alpha counts.
    pub cover: Option<(f32, bool)>,
}

/// What to draw `after` this long into a switch; None once it is over.
pub fn stage(plan: &Plan, after: Duration) -> Option<Stage> {
    let share = |length: Duration| after.as_secs_f32() / length.as_secs_f32().max(0.001);
    let none = Stage {
        new_under: false,
        scene: None,
        color: None,
        cover: None,
    };
    match *plan {
        Plan::Fade { length } => {
            let x = share(length);
            // Slow at both ends: a fade at an even pace looks as if it stops short.
            (x < 1.0).then_some(Stage {
                scene: Some(x * x * (3.0 - 2.0 * x)),
                ..none
            })
        }
        Plan::Color { length, rgb } => {
            let x = share(length);
            (x < 1.0).then(|| Stage {
                new_under: x >= 0.5,
                color: Some((rgb, 1.0 - (2.0 * x - 1.0).abs())),
                ..none
            })
        }
        Plan::Cover {
            length,
            cut,
            fade,
            alpha,
        } => {
            let x = share(length);
            let strength = if fade <= 0.0 {
                1.0
            } else {
                (x / fade).min((1.0 - x) / fade).clamp(0.0, 1.0)
            };
            (x < 1.0).then_some(Stage {
                new_under: x >= cut,
                cover: Some((strength, alpha)),
                ..none
            })
        }
    }
}

// ---------------------------------------------------------------------------------
// The cover's file

/// Something made on one thread for another (see `pipeline::scene`).
struct Handover<T>(T);
unsafe impl<T> Send for Handover<T> {}

/// A picture read from an image file: blue, green, red, alpha for each pixel.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

enum Read {
    Reading,
    Failed,
    Image,
    Video { length: Duration },
}

struct State {
    read: Read,
    /// An image's picture, until the pipeline takes it.
    image: Option<Image>,
    /// A video's newest picture, until the pipeline takes it.
    frame: Option<Handover<VideoFrame>>,
    /// When the video was asked to play.
    play: Option<Instant>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    stop: AtomicBool,
}

/// The cover's file, read on a thread of its own.
pub struct Cover {
    path: String,
    shared: Arc<Shared>,
}

const IMAGES: [&str; 8] = ["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"];

fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGES.contains(&e.to_ascii_lowercase().as_str()))
}

impl Cover {
    /// Starts reading `path`. A video is decoded on `gpu`.
    pub fn open(path: &str, gpu: Gpu) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                read: Read::Reading,
                image: None,
                frame: None,
                play: None,
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let (theirs, file, gpu) = (shared.clone(), PathBuf::from(path), Handover(gpu));
        let spawned = thread::Builder::new()
            .name("studio cover".into())
            .spawn(move || {
                let gpu = gpu;
                if let Err(e) = run(&theirs, &file, &gpu.0) {
                    eprintln!("studio: the transition's cover {}: {e:#}", file.display());
                    theirs.state.lock().unwrap().read = Read::Failed;
                }
            });
        if let Err(e) = spawned {
            eprintln!("studio: no thread for the transition's cover: {e}");
            shared.state.lock().unwrap().read = Read::Failed;
        }
        Self {
            path: path.to_string(),
            shared,
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// What the file is; None while it is being read, or if it could not be.
    pub fn kind(&self) -> Option<CoverKind> {
        match self.shared.state.lock().unwrap().read {
            Read::Image => Some(CoverKind::Image),
            Read::Video { length } => Some(CoverKind::Video { length }),
            Read::Reading | Read::Failed => None,
        }
    }

    /// An image's picture, once.
    pub fn take_image(&self) -> Option<Image> {
        self.shared.state.lock().unwrap().image.take()
    }

    /// A video's newest picture since the last one taken.
    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.shared.state.lock().unwrap().frame.take().map(|f| f.0)
    }

    /// Plays a video from its start. Its first picture is there already.
    pub fn play(&self) {
        self.shared.state.lock().unwrap().play = Some(Instant::now());
        self.shared.wake.notify_all();
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake.notify_all();
    }
}

fn run(shared: &Shared, path: &Path, gpu: &Gpu) -> Result<()> {
    // Windows' image codecs and Media Foundation both need COM, which this starts.
    let _mf = MediaFoundation::start()?;
    if is_image(path) {
        let image = read_image(path)?;
        let mut state = shared.state.lock().unwrap();
        state.image = Some(image);
        state.read = Read::Image;
        return Ok(());
    }
    let mut reader = FileReader::open(path, &gpu.device)?;
    let length = reader.duration();
    if length.is_zero() {
        bail!("the file does not say how long it is");
    }
    let stopped = || shared.stop.load(Ordering::Relaxed);
    loop {
        // The first picture is read ahead, so playing starts with no wait.
        let first = reader.next_picture()?.context("the file has no pictures")?;
        {
            let mut state = shared.state.lock().unwrap();
            state.frame = Some(Handover(first));
            state.read = Read::Video { length };
            state.play = None;
        }
        let started = {
            let mut state = shared.state.lock().unwrap();
            loop {
                if stopped() {
                    return Ok(());
                }
                if let Some(at) = state.play.take() {
                    break at;
                }
                state = shared.wake.wait(state).unwrap();
            }
        };
        // Each picture is handed over when its time comes; one that is late is handed
        // over at once, and the pipeline takes only the newest.
        while let Some(frame) = reader.next_picture()? {
            if frame.time > VIDEO_MAX {
                break;
            }
            let due = started + frame.time;
            let wait = due.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                thread::sleep(wait);
            }
            if stopped() {
                return Ok(());
            }
            shared.state.lock().unwrap().frame = Some(Handover(frame));
        }
        // The switch ends with the file; the first picture is not put back before.
        let over = started + length.min(VIDEO_MAX) + Duration::from_millis(250);
        thread::sleep(over.saturating_duration_since(Instant::now()));
        if stopped() {
            return Ok(());
        }
        reader.rewind()?;
    }
}

/// Reads an image file with Windows' own codecs, made smaller if it is very large.
fn read_image(path: &Path) -> Result<Image> {
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource,
        IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
        WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::core::{HSTRING, Interface};

    if !path.is_file() {
        bail!("it is not there any more");
    }
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory
            .CreateDecoderFromFilename(
                &HSTRING::from(path.as_os_str()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .context("Windows cannot read it as an image")?;
        let frame = decoder.GetFrame(0)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let (mut width, mut height) = (0u32, 0u32);
        converter.GetSize(&mut width, &mut height)?;
        if width == 0 || height == 0 {
            bail!("the image is empty");
        }
        let mut source: IWICBitmapSource = converter.cast()?;
        let longer = width.max(height);
        if longer > IMAGE_MAX {
            let scale = IMAGE_MAX as f64 / longer as f64;
            width = ((width as f64 * scale).round() as u32).max(1);
            height = ((height as f64 * scale).round() as u32).max(1);
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&source, width, height, WICBitmapInterpolationModeFant)?;
            source = scaler.cast()?;
        }
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        source.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
        Ok(Image {
            width,
            height,
            pixels,
        })
    }
}

// ---------------------------------------------------------------------------------
// Choosing the file

/// A file chosen as the cover.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverFile {
    path: String,
    name: String,
    /// "image" or "video".
    kind: &'static str,
    /// A video's length in milliseconds.
    ms: Option<u64>,
}

/// What a file is as a cover, or why it cannot be one.
fn cover_file(path: &Path) -> Result<CoverFile> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let text = path
        .to_str()
        .ok_or_else(|| anyhow!("That file's name cannot be kept."))?
        .to_string();
    if is_image(path) {
        // Read once now, so a file that is not an image is refused here.
        let _mf = MediaFoundation::start()?;
        read_image(path).map_err(|e| anyhow!("{name} cannot be used: {e:#}."))?;
        return Ok(CoverFile {
            path: text,
            name,
            kind: "image",
            ms: None,
        });
    }
    let _mf = MediaFoundation::start()?;
    let info = aw_file::probe(path).map_err(|e| anyhow!("{name} cannot be used: {e:#}."))?;
    if info.duration.is_zero() {
        bail!("{name} cannot be used: it does not say how long it is.");
    }
    Ok(CoverFile {
        path: text,
        name,
        kind: "video",
        ms: Some(info.duration.min(VIDEO_MAX).as_millis() as u64),
    })
}

/// Asks for the image or video that covers a scene switch. None if nothing was chosen.
#[tauri::command]
pub async fn pick_transition_cover(
    window: tauri::WebviewWindow,
) -> Result<Option<CoverFile>, String> {
    let owner = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = open_dialog(owner)? else {
            return Ok(None);
        };
        cover_file(&path).map(Some).map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What the saved cover file is now (it may have been moved since it was chosen).
#[tauri::command]
pub async fn transition_cover(path: String) -> Result<CoverFile, String> {
    tauri::async_runtime::spawn_blocking(move || {
        cover_file(Path::new(&path)).map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Windows' Open dialog for an image or a video, in front of `owner`. None if cancelled.
/// On a thread of its own: the dialog needs a single-threaded COM apartment.
fn open_dialog(owner: isize) -> Result<Option<PathBuf>, String> {
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, w};

    thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetFileTypes(&[
                COMDLG_FILTERSPEC {
                    pszName: w!("Images and videos"),
                    pszSpec: w!(
                        "*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.tif;*.tiff;*.webp;*.mp4;*.mov;*.mkv;*.webm;*.avi;*.wmv;*.m4v"
                    ),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("All files"),
                    pszSpec: w!("*.*"),
                },
            ])?;
            dialog.SetTitle(w!("Cover for scene transitions"))?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)?;
            let owner = (owner != 0).then_some(HWND(owner as *mut _));
            match dialog.Show(owner) {
                Ok(()) => {}
                Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => return Ok(None),
                Err(e) => return Err(e),
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string();
            CoTaskMemFree(Some(name.0 as *const _));
            path.map(|p| Some(PathBuf::from(p)))
                .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
        })();
        if com {
            CoUninitialize();
        }
        result.map_err(|e| format!("The Open dialog failed: {e}"))
    })
    .join()
    .unwrap_or_else(|_| Err("The Open dialog failed.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn settings_become_a_plan() {
        let mut t = Transition::default();
        assert_eq!(t.plan(None), Some(Plan::Fade { length: ms(300) }));
        t.kind = Kind::Instant;
        assert_eq!(t.plan(None), None);
        t.kind = Kind::Color;
        t.color = "#ff0000".into();
        t.ms = 5;
        assert_eq!(
            t.plan(None),
            Some(Plan::Color {
                length: ms(50),
                rgb: [1.0, 0.0, 0.0]
            })
        );
        // A cover that is not there: at once.
        t.kind = Kind::Cover;
        t.ms = 1000;
        assert_eq!(t.plan(None), None);
        // An image comes and goes; the scene changes while it is whole.
        t.cut = 0.0;
        let Some(Plan::Cover {
            cut,
            fade,
            alpha,
            length,
        }) = t.plan(Some(CoverKind::Image))
        else {
            panic!("no plan");
        };
        assert!(cut == IMAGE_FADE && fade == IMAGE_FADE && alpha && length == ms(1000));
        // A video takes its own time and is there whole throughout.
        t.cut = 0.4;
        let video = CoverKind::Video {
            length: Duration::from_secs(90),
        };
        assert_eq!(
            t.plan(Some(video)),
            Some(Plan::Cover {
                length: VIDEO_MAX,
                cut: 0.4,
                fade: 0.0,
                alpha: false
            })
        );
        // Saved settings without the transition get the usual one.
        let saved: Transition = serde_json::from_str(r#"{"kind":"color"}"#).unwrap();
        assert!(saved.kind == Kind::Color && saved.ms == 300 && saved.cut == 0.5);
    }

    #[test]
    fn a_fade_shows_more_and_more_of_the_new_scene() {
        let plan = Plan::Fade { length: ms(400) };
        let at = |v| stage(&plan, ms(v));
        assert_eq!(at(0).unwrap().scene, Some(0.0));
        assert_eq!(at(200).unwrap().scene, Some(0.5));
        assert!(at(100).unwrap().scene.unwrap() < at(300).unwrap().scene.unwrap());
        assert!(!at(399).unwrap().new_under);
        assert_eq!(at(400), None);
    }

    #[test]
    fn a_color_fade_changes_scene_under_the_color() {
        let plan = Plan::Color {
            length: ms(1000),
            rgb: [1.0; 3],
        };
        let at = |v| stage(&plan, ms(v)).unwrap();
        assert!(!at(0).new_under && at(0).color.unwrap().1 == 0.0);
        assert!(!at(250).new_under && (at(250).color.unwrap().1 - 0.5).abs() < 1e-4);
        assert!(at(500).new_under && (at(500).color.unwrap().1 - 1.0).abs() < 1e-4);
        assert!(at(750).new_under && (at(750).color.unwrap().1 - 0.5).abs() < 1e-4);
        assert_eq!(stage(&plan, ms(1000)), None);
    }

    #[test]
    fn a_cover_hides_the_change() {
        let image = Plan::Cover {
            length: ms(1000),
            cut: 0.5,
            fade: 0.25,
            alpha: true,
        };
        let at = |v| stage(&image, ms(v)).unwrap();
        assert!((at(125).cover.unwrap().0 - 0.5).abs() < 1e-4 && !at(125).new_under);
        assert!(at(400).cover.unwrap().0 == 1.0 && !at(400).new_under);
        assert!(at(600).cover.unwrap().0 == 1.0 && at(600).new_under);
        assert!((at(875).cover.unwrap().0 - 0.5).abs() < 1e-3 && at(875).cover.unwrap().1);
        let video = Plan::Cover {
            length: ms(2000),
            cut: 0.25,
            fade: 0.0,
            alpha: false,
        };
        let at = |v| stage(&video, ms(v)).unwrap();
        assert_eq!(at(0).cover, Some((1.0, false)));
        assert!(!at(499).new_under && at(500).new_under);
        assert_eq!(stage(&video, ms(2000)), None);
    }

    #[test]
    fn images_are_told_from_videos_by_name() {
        assert!(is_image(Path::new(r"C:\a\Logo.PNG")));
        assert!(!is_image(Path::new(r"C:\a\stinger.webm")));
        assert!(!is_image(Path::new(r"C:\a\none")));
    }
}

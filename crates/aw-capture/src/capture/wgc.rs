//! A monitor or window captured with Windows Graphics Capture.
//!
//! Windows hands its pictures to a pool of three textures. As each one arrives the
//! older one waiting is handed back at once, without being copied: the pool always has
//! room, and whoever takes a picture gets the newest. The picture taken is kept until the
//! next one is (`Capture::take`), so its texture can be read straight from, with no copy
//! of our own.
//!
//! Windows 11 leaves its yellow outline out when asked. Windows 11 24H2 and later also
//! send no more pictures a second than they are asked for (`MinUpdateInterval`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Result, bail};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
    GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
use windows::core::{IInspectable, Interface, factory};

use super::{Frame, Held};
use crate::clock::TICKS_PER_SEC;

/// Textures in the pool: one with whoever took a picture, one waiting to be taken, one
/// for Windows to draw the next into.
const BUFFERS: i32 = 3;

pub(super) struct Graphics {
    item: GraphicsCaptureItem,
    device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    pool_size: SizeInt32,
    session: GraphicsCaptureSession,
    /// The newest picture Windows sent that nobody has taken yet.
    latest: Arc<Mutex<Option<Direct3D11CaptureFrame>>>,
    frame_arrived_token: i64,
    closed_token: i64,
    pub closed: Arc<AtomicBool>,
    window: Option<isize>,
    stopped: bool,
    pub size: (u32, u32),
}

impl Graphics {
    pub fn of_monitor(
        device: &IDirect3DDevice,
        monitor: HMONITOR,
        outline: bool,
        fps: u32,
        arrived: Sender<()>,
    ) -> Result<Self> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item = unsafe { interop.CreateForMonitor(monitor) }
            .map_err(|e| anyhow::anyhow!("could not create a capture item for the monitor: {e}"))?;
        Self::start(device, item, outline, fps, arrived)
    }

    pub fn of_window(
        device: &IDirect3DDevice,
        handle: isize,
        outline: bool,
        fps: u32,
        arrived: Sender<()>,
    ) -> Result<Self> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item = unsafe { interop.CreateForWindow(HWND(handle as *mut _)) }
            .map_err(|_| anyhow::anyhow!("that window cannot be captured (it may have closed)"))?;
        let mut capture = Self::start(device, item, outline, fps, arrived)?;
        capture.window = Some(handle);
        Ok(capture)
    }

    fn start(
        device: &IDirect3DDevice,
        item: GraphicsCaptureItem,
        outline: bool,
        fps: u32,
        arrived: Sender<()>,
    ) -> Result<Self> {
        if !GraphicsCaptureSession::IsSupported()? {
            bail!(
                "Windows Graphics Capture is not supported on this system (needs Windows 10 1903 or later)"
            );
        }
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            bail!("there is nothing to capture: the window is minimized or has no size");
        }
        let closed = Arc::new(AtomicBool::new(false));
        let closed_token = {
            let closed = closed.clone();
            item.Closed(
                &TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                    closed.store(true, Ordering::Relaxed);
                    Ok(())
                }),
            )?
        };

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            BUFFERS,
            size,
        )?;
        let latest: Arc<Mutex<Option<Direct3D11CaptureFrame>>> = Arc::default();
        let frame_arrived_token = {
            let latest = latest.clone();
            let source = pool.clone();
            pool.FrameArrived(&TypedEventHandler::<
                Direct3D11CaptureFramePool,
                IInspectable,
            >::new(move |_, _| {
                // Only the newest is kept: the one it replaces goes back unread.
                while let Ok(frame) = source.TryGetNextFrame() {
                    if let Some(older) = latest.lock().unwrap().replace(frame) {
                        let _ = older.Close();
                    }
                }
                let _ = arrived.send(());
                Ok(())
            }))?
        };

        let session = pool.CreateCaptureSession(&item)?;
        if !outline {
            leave_outline_out();
            // Windows 10 has no such switch: there the outline stays.
            let _ = session.SetIsBorderRequired(false);
        }
        // Cursor capture control needs Windows 10 2004; older builds keep the default.
        let _ = session.SetIsCursorCaptureEnabled(true);
        // Windows 11 24H2 and later: no more pictures than the stream takes. A little
        // under the frame interval, so a picture is always there when one is due.
        if fps > 0 {
            let interval = TICKS_PER_SEC / fps as i64 * 9 / 10;
            let _ = session.SetMinUpdateInterval(TimeSpan { Duration: interval });
        }
        session.StartCapture()?;

        Ok(Self {
            item,
            device: device.clone(),
            pool,
            pool_size: size,
            session,
            latest,
            frame_arrived_token,
            closed_token,
            closed,
            window: None,
            stopped: false,
            size: (size.Width as u32, size.Height as u32),
        })
    }

    /// The newest picture sent since the last one taken, if there is one worth having.
    pub fn newest(&mut self) -> Result<Option<Frame>> {
        let Some(frame) = self.latest.lock().unwrap().take() else {
            return Ok(None);
        };
        // A window being closed is hidden first, and the frames it sends then can be
        // black. Keep the picture from before.
        if self
            .window
            .is_some_and(|h| !unsafe { IsWindowVisible(HWND(h as *mut _)) }.as_bool())
        {
            let _ = frame.Close();
            return Ok(None);
        }
        // A window that is closing or minimized sends frames with nothing in them.
        let content = frame.ContentSize()?;
        if content.Width <= 0 || content.Height <= 0 {
            let _ = frame.Close();
            return Ok(None);
        }
        // A resized window: frames from now on come at its new size. This one holds as
        // much of the window as fits.
        if content.Width != self.pool_size.Width || content.Height != self.pool_size.Height {
            self.pool.Recreate(
                &self.device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                BUFFERS,
                content,
            )?;
            self.pool_size = content;
        }
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut desc = Default::default();
        unsafe { texture.GetDesc(&mut desc) };
        Ok(Some(Frame {
            texture,
            content_width: (content.Width.max(1) as u32).min(desc.Width),
            content_height: (content.Height.max(1) as u32).min(desc.Height),
            held: Held::Graphics(frame),
        }))
    }

    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        // Unhook the frame callback first, so it cannot fire on a capture thread while the
        // pool is closing. Releasing an armed pool crashed intermittently on shutdown.
        let _ = self.pool.RemoveFrameArrived(self.frame_arrived_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        if let Some(frame) = self.latest.lock().unwrap().take() {
            let _ = frame.Close();
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Asks Windows, once, to let this app capture without the outline. Windows 11 asks
/// for this before it honours `IsBorderRequired = false` for an app that is not
/// packaged; elsewhere the request does not exist and nothing happens.
fn leave_outline_out() {
    static ASKED: OnceLock<()> = OnceLock::new();
    ASKED.get_or_init(|| {
        if let Ok(request) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
            let _ = request.join();
        }
    });
}

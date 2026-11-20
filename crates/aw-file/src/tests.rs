//! Reading test videos written by `testvideo`, and what the camera's tests share: a
//! device, and the color of a picture on it.

use std::path::PathBuf;

use aw_encode::mf::MediaFoundation;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

use super::testvideo::TestVideo;
use super::*;

pub(crate) fn temp_video(name: &str, spec: &TestVideo) -> PathBuf {
    let path = std::env::temp_dir().join(format!("aw-file-{}-{name}.mp4", std::process::id()));
    spec.write(&path).unwrap();
    path
}

pub(crate) fn device() -> (ID3D11Device, ID3D11DeviceContext) {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .unwrap();
        let device: ID3D11Device = device.unwrap();
        let _ = device
            .cast::<ID3D11Multithread>()
            .unwrap()
            .SetMultithreadProtected(true);
        (device, context.unwrap())
    }
}

/// The color in the middle of a picture.
pub(crate) fn middle(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    frame: &VideoFrame,
) -> [u8; 3] {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame.texture.GetDesc(&mut desc);
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: frame.width,
            Height: frame.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .unwrap();
        let staging = staging.unwrap();
        let area = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: frame.width,
            bottom: frame.height,
            back: 1,
        };
        context.CopySubresourceRegion(
            &staging,
            0,
            0,
            0,
            0,
            &frame.texture,
            frame.subresource,
            Some(&area),
        );
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let offset =
            (frame.height / 2) as usize * mapped.RowPitch as usize + (frame.width / 2) as usize * 4;
        let p = std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(offset), 4);
        let rgb = [p[2], p[1], p[0]];
        context.Unmap(&staging, 0);
        rgb
    }
}

pub(crate) fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| (*x as i32 - y as i32).abs() < 40)
}

#[test]
fn probe_says_how_long_the_file_is() {
    let _mf = MediaFoundation::start().unwrap();
    let spec = TestVideo::default();
    let path = temp_video("probe", &spec);
    let info = probe(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!((info.duration.as_secs_f64() - 12.0).abs() < 0.1, "{info:?}");
}

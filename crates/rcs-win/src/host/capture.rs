use anyhow::{anyhow, Context, Result};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

pub struct DxgiCapturer {
    monitor_index: u32,
    pub bounds: windows::Win32::Foundation::RECT,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    bgra_buf: Vec<u8>,
}

impl DxgiCapturer {
    pub fn new(monitor_index: u32) -> Result<Self> {
        unsafe {
            let feature_levels = [D3D_FEATURE_LEVEL_11_0];
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("D3D11CreateDevice failed")?;

            let device = device.ok_or_else(|| anyhow!("no D3D11 device"))?;
            let context = context.ok_or_else(|| anyhow!("no D3D11 context"))?;

            let (duplication, staging, width, height, bounds) =
                Self::create_duplication(&device, monitor_index)?;

            Ok(Self {
                monitor_index,
                bounds,
                device,
                context,
                duplication,
                staging,
                width,
                height,
                bgra_buf: vec![0u8; (width * height * 4) as usize],
            })
        }
    }

    unsafe fn create_duplication(
        device: &ID3D11Device,
        monitor_index: u32,
    ) -> Result<(IDXGIOutputDuplication, ID3D11Texture2D, u32, u32, windows::Win32::Foundation::RECT)> {
        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = dxgi_device.GetAdapter()?;
        let output = adapter
            .EnumOutputs(monitor_index)
            .with_context(|| format!("monitor index {monitor_index} not found"))?;
        let output1: IDXGIOutput1 = output.cast()?;
        let desc = output.GetDesc()?;
        let bounds = desc.DesktopCoordinates;
        anyhow::ensure!(desc.AttachedToDesktop.as_bool(), "screen is detached");
        let width = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left) as u32;
        let height = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top) as u32;

        let duplication = output1
            .DuplicateOutput(device)
            .context("DuplicateOutput failed")?;

        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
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
        device.CreateTexture2D(&tex_desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| anyhow!("CreateTexture2D staging failed"))?;
        Ok((duplication, staging, width, height, bounds))
    }

    pub fn next_display(&self) -> Result<Option<Self>> {
        unsafe {
            let device: IDXGIDevice = self.device.cast()?;
            let adapter = device.GetAdapter()?;
            let count = (0..32).take_while(|&i| adapter.EnumOutputs(i).is_ok()).count() as u32;
            for step in 1..=count {
                let index = (self.monitor_index + step) % count;
                if index != self.monitor_index && adapter.EnumOutputs(index)?.GetDesc()?.AttachedToDesktop.as_bool() {
                    return Self::new(index).map(Some);
                }
            }
            Ok(None)
        }
    }

    pub fn recreate(&mut self) -> Result<()> {
        unsafe {
            let (duplication, staging, width, height, bounds) =
                Self::create_duplication(&self.device, self.monitor_index)?;
            self.duplication = duplication;
            self.staging = staging;
            self.bounds = bounds;
            self.width = width;
            self.height = height;
            self.bgra_buf.resize((width * height * 4) as usize, 0);
            Ok(())
        }
    }

    /// Captures a new frame if available within `timeout_ms`. Returns `Ok(None)` on timeout.
    pub fn capture_frame(&mut self, timeout_ms: u32) -> Result<Option<(&[u8], u32, u32)>> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let hr = self
                .duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource);

            if let Err(err) = hr {
                if err.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(None);
                }
                if err.code() == DXGI_ERROR_ACCESS_LOST {
                    self.recreate()?;
                    return Ok(None);
                }
                return Err(err.into());
            }

            let res = (|| -> Result<()> {
                let resource = resource.ok_or_else(|| anyhow!("missing desktop resource"))?;
                let tex: ID3D11Texture2D = resource.cast()?;
                self.context.CopyResource(&self.staging, &tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;

                let row_bytes = (self.width * 4) as usize;
                let src_pitch = mapped.RowPitch as usize;
                let src_ptr = mapped.pData as *const u8;
                for y in 0..self.height as usize {
                    let src_row = std::slice::from_raw_parts(src_ptr.add(y * src_pitch), row_bytes);
                    let dst_offset = y * row_bytes;
                    self.bgra_buf[dst_offset..dst_offset + row_bytes].copy_from_slice(src_row);
                }

                self.context.Unmap(&self.staging, 0);
                Ok(())
            })();

            let _ = self.duplication.ReleaseFrame();
            res?;
            Ok(Some((&self.bgra_buf, self.width, self.height)))
        }
    }

    /// Returns the last captured BGRA buffer with dimensions (useful when forcing a keyframe on static desktop).
    pub fn last_frame(&self) -> (&[u8], u32, u32) {
        (&self.bgra_buf, self.width, self.height)
    }
}

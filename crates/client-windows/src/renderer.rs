//! Direct3D 11 presenter: two-plane NV12 upload, one triangle, one shader.
//!
//! Flip-model swap chain, borderless by default, exclusive on request. The NV12
//! planes are uploaded into an R8 and an R8G8 texture instead of an NV12 texture
//! with plane views, because that path works on every D3D11 driver and does not
//! depend on format-view compatibility rules.

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_RENDER_TARGET_VIEW_DESC,
    D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_RTV, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DYNAMIC, D3D11CreateDevice, ID3D11Buffer, ID3D11Device,
    ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8_UNORM,
    DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIFactory1, IDXGIFactory2, IDXGIOutput, IDXGISwapChain1,
};
use windows::core::{Interface, PCSTR};

use client_windows::color::{ColorMatrix, ColorParams, Range, SHADER_SOURCE};

use crate::decoder::Frame;

pub struct Presenter {
    hwnd: HWND,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    factory: IDXGIFactory1,
    swap_chain: IDXGISwapChain1,
    render_target: Option<ID3D11RenderTargetView>,
    vertex_shader: ID3D11VertexShader,
    pixel_shader: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    color_buffer: ID3D11Buffer,
    luma: Option<Texture>,
    chroma: Option<Texture>,
    width: u32,
    height: u32,
    vsync: bool,
    exclusive: bool,
}

struct Texture {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
}

impl Presenter {
    pub fn new(hwnd: HWND, width: u32, height: u32, vsync: bool, range: Range) -> Result<Self> {
        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut device: Option<ID3D11Device> = None;
        let mut feature_level = D3D_FEATURE_LEVEL_10_0;
        let mut context: Option<ID3D11DeviceContext> = None;
        // Safety: all out parameters point to valid stack storage. A hardware
        // device is required; the probe report tells whether one exists.
        let created = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature_level),
                Some(&mut context),
            )
        };
        created.map_err(|error| {
            anyhow!(
                "D3D11 hardware device could not be created ({error}); \
                 the probe report says whether this machine has one"
            )
        })?;
        let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice returned no device"))?;
        let context = context.ok_or_else(|| anyhow!("D3D11CreateDevice returned no context"))?;

        // Safety: creates a DXGI factory; the interface owns its reference.
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.context("CreateDXGIFactory1")?;

        let description = DXGI_SWAP_CHAIN_DESC1 {
            Width: width.max(1),
            Height: height.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: 0,
        };
        let factory2: IDXGIFactory2 = factory.cast().context("IDXGIFactory2")?;
        // Safety: the factory, device and window are alive; the description is
        // fully initialised.
        let swap_chain: IDXGISwapChain1 =
            unsafe { factory2.CreateSwapChainForHwnd(&device, hwnd, &description, None, None) }
                .context("CreateSwapChainForHwnd")?;

        let render_target = create_render_target(&device, &swap_chain)?;

        // Safety: compiling from an in-memory source with explicit entry points
        // and profiles; error blobs are converted to readable messages.
        let vs_blob = compile(SHADER_SOURCE, "vs_main", "vs_5_0")?;
        // Safety: same contract.
        let ps_blob = compile(SHADER_SOURCE, "ps_main", "ps_5_0")?;
        let mut vertex_shader: Option<ID3D11VertexShader> = None;
        // Safety: the blob holds valid bytecode and the out parameter is valid.
        unsafe {
            device.CreateVertexShader(vs_blob_bytes(&vs_blob), None, Some(&mut vertex_shader))
        }
        .context("CreateVertexShader")?;
        let mut pixel_shader: Option<ID3D11PixelShader> = None;
        // Safety: same contract as above.
        unsafe { device.CreatePixelShader(vs_blob_bytes(&ps_blob), None, Some(&mut pixel_shader)) }
            .context("CreatePixelShader")?;
        let vertex_shader = vertex_shader.ok_or_else(|| anyhow!("no vertex shader"))?;
        let pixel_shader = pixel_shader.ok_or_else(|| anyhow!("no pixel shader"))?;

        let sampler_description = D3D11_SAMPLER_DESC {
            Filter: windows::Win32::Graphics::Direct3D11::D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: windows::Win32::Graphics::Direct3D11::D3D11_COMPARISON_NEVER,
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler: Option<ID3D11SamplerState> = None;
        // Safety: the description is fully initialised and the out parameter is valid.
        unsafe { device.CreateSamplerState(&sampler_description, Some(&mut sampler)) }
            .context("CreateSamplerState")?;
        let sampler = sampler.ok_or_else(|| anyhow!("no sampler state"))?;

        let params = ColorParams::new(ColorMatrix::bt709(range), range);
        let buffer_description = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<ColorParams>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: &params as *const ColorParams as *const core::ffi::c_void,
            SysMemPitch: 0,
            SysMemSlicePitch: 0,
        };
        let mut color_buffer: Option<ID3D11Buffer> = None;
        // Safety: the initial data points at `params`, which lives until the call
        // returns and is copied by the runtime.
        unsafe {
            device.CreateBuffer(&buffer_description, Some(&initial), Some(&mut color_buffer))
        }
        .context("CreateBuffer(constant)")?;
        let color_buffer = color_buffer.ok_or_else(|| anyhow!("no constant buffer"))?;

        let presenter = Self {
            hwnd,
            device,
            context,
            factory,
            swap_chain,
            render_target: Some(render_target),
            vertex_shader,
            pixel_shader,
            sampler,
            color_buffer,
            luma: None,
            chroma: None,
            width,
            height,
            vsync,
            exclusive: false,
        };
        // Safety: the render target is alive and belongs to this device.
        unsafe {
            presenter
                .context
                .OMSetRenderTargets(Some(std::slice::from_ref(&presenter.render_target)), None);
        }
        presenter.apply_viewport();
        Ok(presenter)
    }

    fn apply_viewport(&self) {
        let viewport = windows::Win32::Graphics::Direct3D11::D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: self.width as f32,
            Height: self.height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        // Safety: the viewport is fully initialised.
        unsafe { self.context.RSSetViewports(Some(&[viewport])) };
    }

    /// Uploads one decoded NV12 frame. Textures are recreated when the frame
    /// size changes (resolution switch on the host in a later stage).
    pub fn upload(&mut self, frame: &Frame) -> Result<()> {
        let chroma_width = frame.width / 2;
        let chroma_height = frame.height / 2;
        if frame.width % 2 != 0 || frame.height % 2 != 0 {
            bail!("odd frame size {}x{}", frame.width, frame.height);
        }
        let needs_recreate = match (&self.luma, &self.chroma) {
            (Some(luma), Some(chroma)) => {
                luma.width != frame.width
                    || luma.height != frame.height
                    || chroma.width != chroma_width
                    || chroma.height != chroma_height
            }
            _ => true,
        };
        if needs_recreate {
            self.luma = Some(Texture::new(
                &self.device,
                frame.width,
                frame.height,
                DXGI_FORMAT_R8_UNORM,
            )?);
            self.chroma = Some(Texture::new(
                &self.device,
                chroma_width,
                chroma_height,
                DXGI_FORMAT_R8G8_UNORM,
            )?);
        }
        let luma = self
            .luma
            .as_mut()
            .ok_or_else(|| anyhow!("no luma texture"))?;
        write_plane(&self.context, luma, &frame.luma, frame.width as usize)?;
        let chroma = self
            .chroma
            .as_mut()
            .ok_or_else(|| anyhow!("no chroma texture"))?;
        write_plane(
            &self.context,
            chroma,
            &frame.chroma,
            chroma_width as usize * 2,
        )?;
        Ok(())
    }

    pub fn render(&mut self) -> Result<()> {
        let luma_view = self
            .luma
            .as_ref()
            .ok_or_else(|| anyhow!("no luma texture"))?
            .view
            .clone();
        let chroma_view = self
            .chroma
            .as_ref()
            .ok_or_else(|| anyhow!("no chroma texture"))?
            .view
            .clone();

        let background = [0.0f32, 0.0, 0.0, 1.0];
        // Safety: the render target is alive and bound.
        unsafe {
            if let Some(render_target) = &self.render_target {
                self.context
                    .ClearRenderTargetView(render_target, &background);
            }
            self.context.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            );
            self.context.IASetInputLayout(None);
            self.context.VSSetShader(&self.vertex_shader, None);
            self.context.PSSetShader(&self.pixel_shader, None);
            self.context
                .PSSetConstantBuffers(0, Some(&[Some(self.color_buffer.clone())]));
            self.context
                .PSSetShaderResources(0, Some(&[Some(luma_view), Some(chroma_view)]));
            self.context
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.context.Draw(3, 0);
        }
        let sync_interval = u32::from(self.vsync);
        // Safety: the swap chain is alive.
        let result = unsafe { self.swap_chain.Present(sync_interval, DXGI_PRESENT(0)) };
        result
            .ok()
            .map_err(|error| anyhow!("Present failed: {error}"))
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if width == self.width && height == self.height {
            return Ok(());
        }
        self.width = width.max(1);
        self.height = height.max(1);
        // Safety: all back buffers must be released before ResizeBuffers, which
        // is why the render target is dropped here.
        unsafe {
            self.context.OMSetRenderTargets(None, None);
        }
        self.render_target = None;
        // Safety: no views into the back buffers remain.
        unsafe {
            self.swap_chain.ResizeBuffers(
                0,
                self.width,
                self.height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
        }
        self.render_target = Some(create_render_target(&self.device, &self.swap_chain)?);
        // Safety: the new render target is alive.
        unsafe {
            self.context
                .OMSetRenderTargets(Some(std::slice::from_ref(&self.render_target)), None);
        }
        self.apply_viewport();
        Ok(())
    }

    /// Switches exclusive fullscreen on or off. Both directions are safe to call
    /// repeatedly.
    pub fn set_exclusive(&mut self, enabled: bool, output: Option<&IDXGIOutput>) -> Result<()> {
        if self.exclusive == enabled {
            return Ok(());
        }
        // Safety: the swap chain is alive; the output belongs to this factory.
        unsafe { self.swap_chain.SetFullscreenState(enabled, output) }
            .map_err(|error| anyhow!("SetFullscreenState({enabled}) failed: {error}"))?;
        self.exclusive = enabled;
        Ok(())
    }

    pub fn describe(&self) -> String {
        let luma = self
            .luma
            .as_ref()
            .map(|texture| format!("{}x{}", texture.width, texture.height))
            .unwrap_or_else(|| "none".to_string());
        format!(
            "swap chain {}x{}, video {}x{}, vsync {}, exclusive {}",
            self.width, self.height, luma, self.width, self.vsync, self.exclusive
        )
    }

    pub fn factory(&self) -> &IDXGIFactory1 {
        &self.factory
    }

    pub fn window(&self) -> HWND {
        self.hwnd
    }
}

impl Texture {
    fn new(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    ) -> Result<Self> {
        let description = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        // Safety: the description is fully initialised, no initial data.
        unsafe { device.CreateTexture2D(&description, None, Some(&mut texture)) }
            .context("CreateTexture2D")?;
        let texture = texture.ok_or_else(|| anyhow!("no texture"))?;

        let view_description = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: windows::Win32::Graphics::Direct3D11::D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut view: Option<ID3D11ShaderResourceView> = None;
        // Safety: the texture is alive and the description matches its format.
        unsafe {
            device.CreateShaderResourceView(&texture, Some(&view_description), Some(&mut view))
        }
        .context("CreateShaderResourceView")?;
        let view = view.ok_or_else(|| anyhow!("no shader resource view"))?;
        let bytes_per_pixel = if format == DXGI_FORMAT_R8_UNORM { 1 } else { 2 };
        Ok(Self {
            texture,
            view,
            width,
            height,
            bytes_per_pixel,
        })
    }
}

fn write_plane(
    context: &ID3D11DeviceContext,
    texture: &mut Texture,
    data: &[u8],
    row_bytes: usize,
) -> Result<()> {
    let expected = row_bytes * texture.height as usize;
    if data.len() < expected {
        bail!(
            "plane has {} bytes, expected {} for {}x{}",
            data.len(),
            expected,
            texture.width,
            texture.height
        );
    }
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // Safety: the texture is a dynamic 2D texture; the out parameter is valid.
    unsafe {
        context.Map(
            &texture.texture,
            0,
            D3D11_MAP_WRITE_DISCARD,
            0,
            Some(&mut mapped),
        )
    }
    .context("Map")?;
    // Safety: the runtime reports pitch >= row_bytes for a texture of this width.
    unsafe {
        let destination = mapped.pData as *mut u8;
        let pitch = mapped.RowPitch as usize;
        for row in 0..texture.height as usize {
            let source = data.as_ptr().add(row * row_bytes);
            let target = destination.add(row * pitch);
            std::ptr::copy_nonoverlapping(source, target, row_bytes);
        }
        context.Unmap(&texture.texture, 0);
    }
    let _ = texture.bytes_per_pixel;
    Ok(())
}

fn create_render_target(
    device: &ID3D11Device,
    swap_chain: &IDXGISwapChain1,
) -> Result<ID3D11RenderTargetView> {
    // Safety: the swap chain is alive and has at least one buffer.
    let buffer: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0) }.context("GetBuffer(0)")?;
    let description = D3D11_RENDER_TARGET_VIEW_DESC {
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
        Anonymous: windows::Win32::Graphics::Direct3D11::D3D11_RENDER_TARGET_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
        },
    };
    let mut view: Option<ID3D11RenderTargetView> = None;
    // Safety: the buffer is alive and the description matches its format.
    unsafe { device.CreateRenderTargetView(&buffer, Some(&description), Some(&mut view)) }
        .context("CreateRenderTargetView")?;
    view.ok_or_else(|| anyhow!("no render target view"))
}

fn compile(
    source: &str,
    entry: &str,
    profile: &str,
) -> Result<windows::Win32::Graphics::Direct3D::ID3DBlob> {
    let entry = std::ffi::CString::new(entry).context("entry point")?;
    let profile = std::ffi::CString::new(profile).context("profile")?;
    let mut code: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    let mut errors: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    // Safety: source pointer and length describe the same buffer; the two blobs
    // are valid out parameters.
    let result = unsafe {
        D3DCompile(
            source.as_ptr() as *const core::ffi::c_void,
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr() as *const u8),
            PCSTR(profile.as_ptr() as *const u8),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(error) = result {
        let message = errors
            .map(|blob| blob_text(&blob))
            .unwrap_or_else(|| "no compiler message".to_string());
        bail!("shader compilation failed: {error}: {message}");
    }
    code.ok_or_else(|| anyhow!("shader compilation returned no code"))
}

fn blob_text(blob: &windows::Win32::Graphics::Direct3D::ID3DBlob) -> String {
    // Safety: a D3D blob is a byte buffer; GetBufferPointer and GetBufferSize
    // describe the same allocation.
    unsafe {
        let pointer = blob.GetBufferPointer() as *const u8;
        let size = blob.GetBufferSize();
        if pointer.is_null() || size == 0 {
            return String::new();
        }
        let bytes = std::slice::from_raw_parts(pointer, size);
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    }
}

fn vs_blob_bytes(blob: &windows::Win32::Graphics::Direct3D::ID3DBlob) -> &[u8] {
    // Safety: the blob's pointer and size describe the same allocation.
    unsafe {
        let pointer = blob.GetBufferPointer() as *const u8;
        let size = blob.GetBufferSize();
        std::slice::from_raw_parts(pointer, size)
    }
}

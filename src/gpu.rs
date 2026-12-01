//! Liquid Glass on the graphics card (Direct3D 11 compute shaders).
//!
//! glass.rs can do every step on the processor. Here the same steps run as
//! three small shaders: `shrink` (makes a big blur cheap), `blur` (one pass
//! per direction) and `lens` (bend, light, tint, white-ink cap, rim glow: the
//! same math as glass.rs). Only the finished glass comes back from the card,
//! as the image Slint already draws, so the windows themselves don't change:
//! the island stays a layered window, click-through and in screenshots.
//!
//! The device (and with it the graphics driver, tens of MB) is created the
//! first time live glass asks for it, and released when nothing uses it.
//!
//! Rust notes for a TS developer: Direct3D objects are COM interfaces; cloning
//! one only bumps its reference count, and dropping the last one frees it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::{Rgba8Pixel, SharedPixelBuffer};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::core::{Result, s};

/// Average f x f blocks (f = `radius`) of the screen copy into a smaller texture.
const SHRINK_HLSL: &str = r#"
Texture2D<float4> src : register(t0);
RWTexture2D<float4> dst : register(u0);
cbuffer B : register(b0) { int2 dir; int radius; float sigma; int2 size; int2 srcSize; };
[numthreads(16, 16, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= (uint)size.x || id.y >= (uint)size.y) return;
    float3 acc = 0;
    for (int j = 0; j < radius; j++)
        for (int i = 0; i < radius; i++)
            acc += src.Load(int3(min(int2(id.xy) * radius + int2(i, j), srcSize - 1), 0)).rgb;
    dst[id.xy] = float4(acc / (radius * radius), 1);
}
"#;

/// One direction of a Gaussian blur.
const BLUR_HLSL: &str = r#"
Texture2D<float4> src : register(t0);
RWTexture2D<float4> dst : register(u0);
cbuffer B : register(b0) { int2 dir; int radius; float sigma; int2 size; int2 srcSize; };
[numthreads(16, 16, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= (uint)size.x || id.y >= (uint)size.y) return;
    float3 acc = 0;
    float wsum = 0;
    for (int k = -radius; k <= radius; k++) {
        int2 p = clamp(int2(id.xy) + dir * k, int2(0, 0), size - 1);
        float w = exp(-(k * k) / (2 * sigma * sigma));
        acc += src.Load(int3(p, 0)).rgb * w;
        wsum += w;
    }
    dst[id.xy] = float4(acc / wsum, 1);
}
"#;

/// The glass itself: see glass.rs `render_cpu` for the same steps, explained.
/// Pane 0 shapes the image (outside it is see-through); later panes are glass
/// on top of it (a sidebar), each with its own lens and rim.
const LENS_HLSL: &str = r#"
Texture2D<float4> frosted : register(t0);
SamplerState lin : register(s0);
RWTexture2D<float4> dst : register(u0);
RWByteAddressBuffer lumaOut : register(u1);
cbuffer P : register(b0) {
    float2 origin; float2 srcSize;
    uint2 outSize; uint paneCount; uint darkInk;
    float3 tint; float whiteMax;
    float4 rect[4];  // x, y, w, h
    float4 shape[4]; // corner radius, magnify, bend, band
    float4 light[4]; // glow width, rim width, tint amount, glow strength
};
groupshared uint gsLuma;
groupshared uint gsCount;
[numthreads(16, 16, 1)]
void main(uint3 id : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    if (gi == 0) { gsLuma = 0; gsCount = 0; }
    GroupMemoryBarrierWithGroupSync();
    if (id.x < outSize.x && id.y < outSize.y) {
        float2 l = float2(id.xy) + 0.5;
        float3 col = 0;
        float alpha = 0;
        float luma = -1;
        const float3 W = float3(0.2126, 0.7152, 0.0722);
        for (uint k = 0; k < paneCount; k++) {
            float4 rc = rect[k];
            float r = clamp(shape[k].x, 0, min(rc.z, rc.w) * 0.5);
            float2 p = l - (rc.xy + rc.zw * 0.5);
            float2 q = abs(p) - (rc.zw * 0.5 - r);
            float2 n;
            float d;
            if (q.x > 0 && q.y > 0) { float len = max(length(q), 1e-4); n = q / len; d = r - len; }
            else if (q.x > q.y) { n = float2(1, 0); d = r - q.x; }
            else { n = float2(0, 1); d = r - q.y; }
            n = float2(p.x < 0 ? -n.x : n.x, p.y < 0 ? -n.y : n.y);
            float cover = saturate(d + 0.5);
            if (cover <= 0) continue;
            float t = max(1 - max(d, 0) / shape[k].w, 0);
            float e = shape[k].z * t * t * (3 - 2 * t);
            float2 sp = origin + l - p * shape[k].y + n * e;
            float3 c = frosted.SampleLevel(lin, sp / srcSize, 0).rgb;
            float L = dot(c, W);
            if (k == 0) luma = L;
            c = (L + (c - L) * 1.8) * 1.15;
            c += (tint - c) * light[k].z;
            if (darkInk == 0) {
                c = saturate(c);
                float li = dot(c * c, W);
                if (li > whiteMax) c *= sqrt((whiteMax + (li - whiteMax) * 0.02) / li);
            }
            float glow = 0.35 * exp(-max(d, 0) / light[k].x);
            if (d < light[k].y) {
                float tl = max(-(n.x + n.y) * 0.70710678, 0);
                float br = max((n.x + n.y) * 0.70710678, 0);
                glow += (0.55 + 0.4 * tl + 0.1 * br) * (1 - max(d, 0) / light[k].y);
            }
            glow = min(glow * light[k].w, 1);
            c = saturate(c + (1 - c) * glow);
            if (k == 0) { col = c; alpha = cover; } else { col = lerp(col, c, cover); }
        }
        dst[id.xy] = float4(col, alpha);
        if (luma >= 0) {
            InterlockedAdd(gsLuma, (uint)(saturate(luma) * 255 + 0.5));
            InterlockedAdd(gsCount, 1);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi == 0 && gsCount > 0) {
        lumaOut.InterlockedAdd(0, gsLuma);
        lumaOut.InterlockedAdd(4, gsCount);
    }
}
"#;

#[repr(C)]
struct BlurCb {
    dir: [i32; 2],
    radius: i32,
    sigma: f32,
    size: [i32; 2],
    src: [i32; 2],
}

#[repr(C)]
struct LensCb {
    origin: [f32; 2],
    src: [f32; 2],
    out: [u32; 2],
    count: u32,
    dark_ink: u32,
    tint: [f32; 3],
    white_max: f32,
    rect: [[f32; 4]; 4],
    shape: [[f32; 4]; 4],
    light: [[f32; 4]; 4],
}

/// One rounded rectangle of glass, in output pixels, and how it bends and shines.
#[derive(Clone, Copy, Debug)]
pub struct Pane {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub r: f32,
    /// pulled toward the center (magnified), 0..
    pub mag: f32,
    /// how far the rim reaches outside, px
    pub bend: f32,
    /// how deep the rim bend goes, px
    pub band: f32,
    pub glow_w: f32,
    pub rim_w: f32,
    /// how much the tint covers, 0..1
    pub tint_a: f32,
    /// glow and rim strength, 1 = the island's
    pub glow: f32,
}

/// The frosted screen copy, on the card.
pub struct Frosted {
    srv: ID3D11ShaderResourceView,
    /// size of the screen copy (the texture itself may be smaller: see `frost`)
    w: u32,
    h: u32,
}

/// A render target of one size, and its copy the CPU can read.
struct Out {
    w: u32,
    h: u32,
    tex: ID3D11Texture2D,
    uav: ID3D11UnorderedAccessView,
    read: ID3D11Texture2D,
}

pub struct Gpu {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    shrink: ID3D11ComputeShader,
    blur: ID3D11ComputeShader,
    lens: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    cb_blur: ID3D11Buffer,
    cb_lens: ID3D11Buffer,
    luma: ID3D11Buffer,
    luma_uav: ID3D11UnorderedAccessView,
    luma_read: ID3D11Buffer,
    /// render targets by size, most recently used first (island and Settings)
    outs: RefCell<Vec<Out>>,
}

thread_local! {
    static GPU: RefCell<Option<Rc<Gpu>>> = const { RefCell::new(None) };
    static FAILED: Cell<bool> = const { Cell::new(false) };
}

/// The device, created on first use. None when there's no usable card (or
/// creating it failed before: then glass stays on the processor until `release`).
pub fn get() -> Option<Rc<Gpu>> {
    if FAILED.with(|f| f.get()) {
        return None;
    }
    GPU.with(|g| {
        let mut g = g.borrow_mut();
        if g.is_none() {
            match Gpu::new() {
                Ok(gpu) => *g = Some(Rc::new(gpu)),
                Err(_) => FAILED.with(|f| f.set(true)),
            }
        }
        g.clone()
    })
}

/// Nothing needs the card now: let the device go (and allow a new try later).
pub fn release() {
    GPU.with(|g| g.borrow_mut().take());
    FAILED.with(|f| f.set(false));
}

/// Settings' glass is gone: let its big render targets go (the island's
/// come back on its next frame).
pub fn trim() {
    GPU.with(|g| {
        if let Some(g) = g.borrow().as_ref() {
            g.outs.borrow_mut().clear();
        }
    });
}

/// A call failed (the driver restarted, the card was removed): drop the device;
/// the next capture makes a new one.
pub fn lost() {
    GPU.with(|g| g.borrow_mut().take());
}

fn compile(dev: &ID3D11Device, src: &str) -> Result<ID3D11ComputeShader> {
    let mut code = None;
    let mut errors = None;
    unsafe {
        D3DCompile(
            src.as_ptr() as _,
            src.len(),
            s!("glass"),
            None,
            None::<&ID3DInclude>,
            s!("main"),
            s!("cs_5_0"),
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &mut code,
            Some(&mut errors),
        )?;
        let code: ID3DBlob = code.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize());
        let mut cs = None;
        dev.CreateComputeShader(bytes, None::<&ID3D11ClassLinkage>, Some(&mut cs))?;
        cs.ok_or_else(windows::core::Error::empty)
    }
}

fn buffer(dev: &ID3D11Device, desc: D3D11_BUFFER_DESC) -> Result<ID3D11Buffer> {
    let mut b = None;
    unsafe { dev.CreateBuffer(&desc, None, Some(&mut b))? };
    b.ok_or_else(windows::core::Error::empty)
}

fn texture(dev: &ID3D11Device, w: u32, h: u32, format: DXGI_FORMAT, usage: D3D11_USAGE, bind: u32, cpu: u32, init: Option<&D3D11_SUBRESOURCE_DATA>) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: cpu,
        MiscFlags: 0,
    };
    let mut t = None;
    unsafe { dev.CreateTexture2D(&desc, init.map(|i| i as *const _), Some(&mut t))? };
    t.ok_or_else(windows::core::Error::empty)
}

const SRV: u32 = D3D11_BIND_SHADER_RESOURCE.0 as u32;
const UAV: u32 = D3D11_BIND_UNORDERED_ACCESS.0 as u32;

impl Gpu {
    fn new() -> Result<Gpu> {
        let mut dev = None;
        let mut ctx = None;
        unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_SINGLETHREADED,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
        }
        let dev: ID3D11Device = dev.ok_or_else(windows::core::Error::empty)?;
        let ctx = ctx.ok_or_else(windows::core::Error::empty)?;
        let sampler = unsafe {
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut s = None;
            dev.CreateSamplerState(&desc, Some(&mut s))?;
            s.ok_or_else(windows::core::Error::empty)?
        };
        let cb = |size: usize| {
            buffer(&dev, D3D11_BUFFER_DESC {
                ByteWidth: size as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            })
        };
        let cb_blur = cb(std::mem::size_of::<BlurCb>())?;
        let cb_lens = cb(std::mem::size_of::<LensCb>())?;
        // two counters (brightness sum, pixels) the lens adds into
        let luma = buffer(&dev, D3D11_BUFFER_DESC {
            ByteWidth: 8,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: UAV,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32,
            ..Default::default()
        })?;
        let luma_uav = unsafe {
            let desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_UAV { FirstElement: 0, NumElements: 2, Flags: D3D11_BUFFER_UAV_FLAG_RAW.0 as u32 },
                },
            };
            let mut v = None;
            dev.CreateUnorderedAccessView(&luma, Some(&desc), Some(&mut v))?;
            v.ok_or_else(windows::core::Error::empty)?
        };
        let luma_read = buffer(&dev, D3D11_BUFFER_DESC {
            ByteWidth: 8,
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        })?;
        Ok(Gpu {
            shrink: compile(&dev, SHRINK_HLSL)?,
            blur: compile(&dev, BLUR_HLSL)?,
            lens: compile(&dev, LENS_HLSL)?,
            dev,
            ctx,
            sampler,
            cb_blur,
            cb_lens,
            luma,
            luma_uav,
            luma_read,
            outs: RefCell::new(Vec::new()),
        })
    }

    fn srv(&self, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let mut v = None;
        unsafe { self.dev.CreateShaderResourceView(t, None, Some(&mut v))? };
        v.ok_or_else(windows::core::Error::empty)
    }

    fn uav(&self, t: &ID3D11Texture2D) -> Result<ID3D11UnorderedAccessView> {
        let mut v = None;
        unsafe { self.dev.CreateUnorderedAccessView(t, None, Some(&mut v))? };
        v.ok_or_else(windows::core::Error::empty)
    }

    /// Run `cs` reading `src` (t0) and writing `dst` (u0, plus u1), over w x h.
    fn run(&self, cs: &ID3D11ComputeShader, src: &ID3D11ShaderResourceView, dst: &[Option<ID3D11UnorderedAccessView>], w: u32, h: u32) {
        unsafe {
            self.ctx.CSSetShader(cs, None);
            self.ctx.CSSetShaderResources(0, Some(&[Some(src.clone())]));
            self.ctx.CSSetUnorderedAccessViews(0, dst.len() as u32, Some(dst.as_ptr()), None);
            self.ctx.Dispatch(w.div_ceil(16), h.div_ceil(16), 1);
            // unbind, so the next pass may read what this one wrote
            self.ctx.CSSetShaderResources(0, Some(&[None]));
            let none: [Option<ID3D11UnorderedAccessView>; 2] = [None, None];
            self.ctx.CSSetUnorderedAccessViews(0, 2, Some(none.as_ptr()), None);
        }
    }

    fn set_blur(&self, cb: BlurCb) {
        unsafe {
            self.ctx.UpdateSubresource(&self.cb_blur, 0, None, &cb as *const _ as _, 0, 0);
            self.ctx.CSSetConstantBuffers(0, Some(&[Some(self.cb_blur.clone())]));
        }
    }

    /// Upload a screen copy (top-down BGRA rows, w x h) and frost it: a
    /// Gaussian blur of `sigma` px. A big blur first shrinks the copy (the lens
    /// samples it smoothly anyway), so its cost stays small.
    pub fn frost(&self, bgra: &[[u8; 4]], w: u32, h: u32, sigma: f32) -> Result<Frosted> {
        let init = D3D11_SUBRESOURCE_DATA { pSysMem: bgra.as_ptr() as _, SysMemPitch: w * 4, SysMemSlicePitch: 0 };
        let src = texture(&self.dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_IMMUTABLE, SRV, 0, Some(&init))?;
        let f = ((sigma / 3.0).floor() as u32).clamp(1, 4);
        let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
        let a = texture(&self.dev, sw, sh, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, SRV | UAV, 0, None)?;
        let (a_srv, a_uav) = (self.srv(&a)?, self.uav(&a)?);
        let size = [sw as i32, sh as i32];
        let src_size = [w as i32, h as i32];
        self.set_blur(BlurCb { dir: [0, 0], radius: f as i32, sigma: 0.0, size, src: src_size });
        self.run(&self.shrink, &self.srv(&src)?, &[Some(a_uav.clone())], sw, sh);
        let sigma = sigma / f as f32;
        let radius = (sigma * 3.0).ceil() as i32;
        if sigma >= 0.3 && radius > 0 {
            let b = texture(&self.dev, sw, sh, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, SRV | UAV, 0, None)?;
            self.set_blur(BlurCb { dir: [1, 0], radius, sigma, size, src: src_size });
            self.run(&self.blur, &a_srv, &[Some(self.uav(&b)?)], sw, sh);
            self.set_blur(BlurCb { dir: [0, 1], radius, sigma, size, src: src_size });
            self.run(&self.blur, &self.srv(&b)?, &[Some(a_uav)], sw, sh);
        }
        Ok(Frosted { srv: a_srv, w, h })
    }

    /// A render target of this size (kept for the next frame of the same size).
    fn out(&self, w: u32, h: u32) -> Result<(ID3D11Texture2D, ID3D11UnorderedAccessView, ID3D11Texture2D)> {
        let mut outs = self.outs.borrow_mut();
        if let Some(i) = outs.iter().position(|o| o.w == w && o.h == h) {
            let o = outs.remove(i);
            let r = (o.tex.clone(), o.uav.clone(), o.read.clone());
            outs.insert(0, o);
            return Ok(r);
        }
        let tex = texture(&self.dev, w, h, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, UAV, 0, None)?;
        let read = texture(&self.dev, w, h, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, None)?;
        let uav = self.uav(&tex)?;
        outs.insert(0, Out { w, h, tex: tex.clone(), uav: uav.clone(), read: read.clone() });
        outs.truncate(3);
        Ok((tex, uav, read))
    }

    /// Draw the panes (up to 4) into a w x h image; pixel (0, 0) looks at
    /// `origin` in the screen copy. Gives back the image and the average
    /// brightness behind pane 0 (0..1).
    #[allow(clippy::too_many_arguments)]
    pub fn lens(&self, fr: &Frosted, w: u32, h: u32, origin: (f32, f32), panes: &[Pane], tint: [f32; 3], dark_ink: bool, white_max: f32) -> Result<(SharedPixelBuffer<Rgba8Pixel>, f32)> {
        let (tex, uav, read) = self.out(w, h)?;
        let mut cb = LensCb {
            origin: [origin.0, origin.1],
            src: [fr.w as f32, fr.h as f32],
            out: [w, h],
            count: panes.len().min(4) as u32,
            dark_ink: dark_ink as u32,
            tint,
            white_max,
            rect: [[0.0; 4]; 4],
            shape: [[0.0; 4]; 4],
            light: [[0.0; 4]; 4],
        };
        for (k, p) in panes.iter().take(4).enumerate() {
            cb.rect[k] = [p.x, p.y, p.w, p.h];
            cb.shape[k] = [p.r, p.mag, p.bend, p.band.max(1e-3)];
            cb.light[k] = [p.glow_w.max(1e-3), p.rim_w, p.tint_a, p.glow];
        }
        unsafe {
            self.ctx.UpdateSubresource(&self.cb_lens, 0, None, &cb as *const _ as _, 0, 0);
            self.ctx.CSSetConstantBuffers(0, Some(&[Some(self.cb_lens.clone())]));
            self.ctx.CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.ctx.ClearUnorderedAccessViewUint(&self.luma_uav, &[0; 4]);
        }
        self.run(&self.lens, &fr.srv, &[Some(uav), Some(self.luma_uav.clone())], w, h);
        let mut img = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        let luma;
        unsafe {
            self.ctx.CopyResource(&read, &tex);
            self.ctx.CopyResource(&self.luma_read, &self.luma);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let dst = img.make_mut_bytes();
            let row = w as usize * 4;
            for y in 0..h as usize {
                // SAFETY: the mapped texture holds h rows of RowPitch bytes, each >= w*4.
                let s = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), row);
                dst[y * row..(y + 1) * row].copy_from_slice(s);
            }
            self.ctx.Unmap(&read, 0);
            self.ctx.Map(&self.luma_read, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let sums = std::slice::from_raw_parts(m.pData as *const u32, 2);
            luma = if sums[1] > 0 { sums[0] as f32 / 255.0 / sums[1] as f32 } else { 0.0 };
            self.ctx.Unmap(&self.luma_read, 0);
        }
        Ok((img, luma))
    }
}

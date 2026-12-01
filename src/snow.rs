//! Snow: flakes drift down over the desktop in the wind and settle into
//! drifts on the taskbar, on the tops of windows and on desktop icons.
//!
//! Why this needs the graphics card: falling snow covers every monitor and
//! moves every frame. The island's processor path (a layered window that hands
//! Windows a whole bitmap each frame) would push about 33 MB a frame at 4K.
//! Here a Direct3D 11 device draws a few hundred small quads into one
//! DirectComposition swap chain per monitor, and Windows' compositor (on the
//! card too) lays them over the desktop. The overlays are click-through and
//! never take focus.
//!
//! Everything runs on its own thread with its own device, windows and message
//! loop, so the island never waits on a snow frame. The UI thread holds a
//! `Snow` and talks to the thread through a channel; dropping it stops the
//! thread, closes the overlays and lets the device (and the driver) go.
//!
//! Rust notes for a TS developer: `std::thread::spawn` takes a closure that
//! *moves* what it uses into the new thread, so the receiver half of the
//! channel lives there and the sender stays with `Snow`. COM objects are only
//! touched on the snow thread, which is why none of them have to be `Send`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, PCWSTR, Result, s, w};

/// What Settings > Snow asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// 0 light, 1 snowy, 2 blizzard
    pub amount: i32,
    /// 0 still air, 1 breeze, 2 gusty
    pub wind: i32,
    /// how fast flakes fall: 0 slow, 1 normal, 2 fast
    pub speed: i32,
    pub taskbar: bool,
    pub windows: bool,
    pub icons: bool,
    /// the pointer brushes drifts away and pushes flakes aside
    pub sweep: bool,
    /// true: on the desktop only, behind every app (a window covers the snow);
    /// false: in front of windows
    pub desktop: bool,
    /// a program filling a whole monitor (full screen, or a borderless
    /// window as big as the screen) hides the snow on that monitor
    pub fullscreen: bool,
    /// no flakes in front of the window you're using (they pass behind it)
    pub focus: bool,
    /// ... a maximized one too (false: snow keeps falling in front of it)
    pub max_clear: bool,
}

/// What the snow thread tells the UI thread.
pub enum Event {
    /// The overlays are up (the island should go back on top of them).
    Ready,
    /// No graphics card could draw the snow.
    Failed,
}

enum Cmd {
    Options(Options),
    Pause(bool),
    /// something changed in front (a new foreground window): look now
    Rescan,
    /// Mochi's boot pressed into the taskbar's drift here (screen px)
    Footprint(f32, f32),
    Stop,
}

/// The running snow. Drop it to stop.
pub struct Snow {
    tx: Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
}

impl Snow {
    pub fn start(opt: Options, paused: bool, notify: impl Fn(Event) + Send + 'static) -> Snow {
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new()
            .name("islo-snow".into())
            .spawn(move || run(rx, opt, paused, notify))
            .ok();
        Snow { tx, thread }
    }

    pub fn set_options(&self, opt: Options) {
        let _ = self.tx.send(Cmd::Options(opt));
    }

    /// Exclusive full screen, battery saver: hide the snow and stop drawing (the drifts wait).
    pub fn pause(&self, paused: bool) {
        let _ = self.tx.send(Cmd::Pause(paused));
    }

    /// The foreground window changed: check for a full-screen program right
    /// away instead of on the next scan.
    pub fn rescan(&self) {
        let _ = self.tx.send(Cmd::Rescan);
    }

    /// Mochi stepped on the taskbar's drift at (x, y), screen px: leave a print.
    pub fn footprint(&self, x: f32, y: f32) {
        let _ = self.tx.send(Cmd::Footprint(x, y));
    }
}

impl Drop for Snow {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The overlay windows, so Liquid Glass can leave them out of its screen copy
/// (a frozen flake in the glass would look like dirt).
static OVERLAYS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

pub fn overlays() -> Vec<HWND> {
    OVERLAYS.lock().map(|v| v.iter().map(|&h| HWND(h as _)).collect()).unwrap_or_default()
}

fn set_overlays(v: Vec<isize>) {
    if let Ok(mut o) = OVERLAYS.lock() {
        *o = v;
    }
}

/// Islo's winter decorations on the taskbar (Settings › Snow › Decorations):
/// where each one stands (screen px) and its outline, so snow settles on them.
static DECOR: Mutex<Vec<(RECT, Vec<Option<f32>>)>> = Mutex::new(Vec::new());

pub fn set_decor(v: Vec<(RECT, Vec<Option<f32>>)>) {
    if let Ok(mut d) = DECOR.lock() {
        *d = v;
    }
}

/// The drifts on the taskbar as they look right now, for Mochi's walk: each
/// one's left edge, surface line and column width (screen px) and the height
/// shown in each column. Empty while the snow isn't shown there.
static DRIFTS: Mutex<Vec<(f32, f32, f32, Vec<f32>)>> = Mutex::new(Vec::new());

fn set_drifts(v: Vec<(f32, f32, f32, Vec<f32>)>) {
    if let Ok(mut d) = DRIFTS.lock() {
        *d = v;
    }
}

/// The top of the snow over the taskbar at screen x: (surface y of the drift's
/// top, how deep it is there), physical px. None where there's no drift.
pub fn drift_at(x: f32) -> Option<(f32, f32)> {
    let d = DRIFTS.lock().ok()?;
    d.iter().find_map(|(x0, y, bin, h)| {
        let i = ((x - x0) / bin).floor();
        if i < 0.0 || i as usize >= h.len() {
            return None;
        }
        // smooth between columns, so whoever walks on it doesn't jitter
        let i = i as usize;
        let lo = i.saturating_sub(2);
        let hi = (i + 2).min(h.len() - 1);
        let depth = h[lo..=hi].iter().sum::<f32>() / (hi - lo + 1) as f32;
        Some((y - depth, depth))
    })
}

// ---------------- the thread ----------------

fn run(rx: Receiver<Cmd>, mut opt: Options, mut paused: bool, notify: impl Fn(Event)) {
    let icons = IconWatch::start();
    let mut lost = 0;
    let mut piles = HashMap::new();
    loop {
        let gfx = match Gfx::new() {
            Ok(g) => g,
            Err(_) => {
                notify(Event::Failed);
                break;
            }
        };
        let mut scene = Scene::new(gfx, &icons);
        if scene.screens.is_empty() {
            notify(Event::Failed);
            break;
        }
        // the snow that had settled stays where it was
        scene.piles = std::mem::take(&mut piles);
        let began = Instant::now();
        match scene.run(&rx, &mut opt, &mut paused, &notify) {
            Exit::Stop => break,
            Exit::Lost => {
                // The driver restarted, or Windows' compositor did (it can, after
                // a long time in full screen): new device, new overlays. Only
                // losses in quick succession count against the snow.
                if began.elapsed() > Duration::from_secs(60) {
                    lost = 0;
                }
                lost += 1;
                piles = std::mem::take(&mut scene.piles);
                drop(scene);
                if lost > 3 {
                    notify(Event::Failed);
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    set_overlays(Vec::new());
    set_drifts(Vec::new());
}

/// Where the desktop icons are, asked of Explorer on a thread of its own:
/// that's a call into another program, and if Explorer is slow to answer
/// only the icons' snow waits, never a frame.
struct IconWatch {
    icons: std::sync::Arc<Mutex<Vec<Icon>>>,
    want: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl IconWatch {
    fn start() -> IconWatch {
        use std::sync::atomic::Ordering;
        let w = IconWatch { icons: Default::default(), want: Default::default(), stop: Default::default() };
        let (icons, want, stop) = (w.icons.clone(), w.want.clone(), w.stop.clone());
        let _ = std::thread::Builder::new().name("islo-snow-icons".into()).spawn(move || {
            unsafe {
                // the shell's COM objects
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            // each icon's picture, read once (and again after a minute: the
            // Recycle Bin fills up), by the item it shows and its size
            let mut shapes: HashMap<(String, i32), (Instant, Vec<Option<f32>>)> = HashMap::new();
            while !stop.load(Ordering::Relaxed) {
                if want.load(Ordering::Relaxed) {
                    if let Some(v) = desktop_icons(&mut shapes) {
                        if let Ok(mut i) = icons.lock() {
                            *i = v;
                        }
                    }
                }
                for _ in 0..25 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            unsafe { CoUninitialize() };
        });
        w
    }
}

impl Drop for IconWatch {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

enum Exit {
    Stop,
    Lost,
}

// ---------------- the graphics card ----------------

/// One quad: a flake or one column of a drift (see SHADER).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Inst {
    /// x0, y0, x1, y1 in the monitor's pixels
    rect: [f32; 4],
    /// kind (0 dot, 1 crystal, 2 drift), opacity, then rotation | left height, right height
    p: [f32; 4],
}

const SHADER: &str = r#"
struct Inst { float4 rect; float4 p; };
StructuredBuffer<Inst> inst : register(t0);
cbuffer C : register(b0) { float2 size; float2 pad; };
struct V {
    float4 pos : SV_Position;
    float2 uv : UV;
    nointerpolation float4 p : P;
    nointerpolation float2 wh : WH;
};
V vs(uint vid : SV_VertexID, uint iid : SV_InstanceID) {
    Inst i = inst[iid];
    float2 c = float2(vid & 1, vid >> 1);
    float2 px = lerp(i.rect.xy, i.rect.zw, c);
    V o;
    o.pos = float4(px / size * float2(2, -2) + float2(-1, 1), 0, 1);
    o.uv = c;
    o.p = i.p;
    o.wh = i.rect.zw - i.rect.xy;
    return o;
}
float seg(float2 p, float2 a, float2 b) {
    float2 pa = p - a, ba = b - a;
    return length(pa - ba * saturate(dot(pa, ba) / dot(ba, ba)));
}
float4 ps(V v) : SV_Target {
    float a = v.p.y;
    if (v.p.x < 0.5) {
        // a soft round flake: a solid core with a 1 px edge and a faint halo
        float R = v.wh.x * 0.5;
        float d = length((v.uv - 0.5) * v.wh);
        float core = saturate(R * 0.62 - d + 0.5);
        float halo = exp(-d * d / (R * R * 0.18)) * 0.35;
        float m = saturate(core + halo) * a;
        return float4(m.xxx, m);
    }
    if (v.p.x < 1.5) {
        // a six-armed crystal with a pair of branches on each arm
        float R = v.wh.x * 0.5 - 1;
        float2 q = (v.uv - 0.5) * v.wh;
        float s, c;
        sincos(v.p.z, s, c);
        q = float2(c * q.x - s * q.y, s * q.x + c * q.y);
        const float SECT = 1.04719755;
        float ang = atan2(q.y, q.x);
        ang = ang - SECT * floor(ang / SECT + 0.5);
        float2 f = length(q) * float2(cos(ang), abs(sin(ang)));
        float w = max(0.55, R * 0.09);
        float d = seg(f, float2(0, 0), float2(R, 0));
        float2 b0 = float2(R * 0.55, 0);
        d = min(d, seg(f, b0, b0 + R * 0.32 * float2(0.5, 0.866)));
        float m = saturate(w - d + 0.6);
        m = max(m, saturate(R * 0.16 - length(q) + 0.6));
        m *= a;
        return float4(m.xxx, m);
    }
    // a drift column: its top slopes from the left height to the right one
    float h = lerp(v.p.z, v.p.w, v.uv.x);
    float y = (1 - v.uv.y) * v.wh.y;       // height above the surface
    float edge = saturate(h - y + 0.5);    // 1 px soft top
    float depth = saturate((h - y) / max(h, 1));
    float3 col = lerp(float3(1, 1, 1), float3(0.80, 0.86, 0.95), depth * 0.85);
    col = lerp(col, float3(1, 1, 1), saturate(1.5 - (h - y)) * 0.6); // the lit crust
    float m = edge * a;
    return float4(col * m, m);
}
"#;

struct Gfx {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    dcomp: IDCompositionDevice,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    blend: ID3D11BlendState,
    cb: ID3D11Buffer,
    inst: Option<(ID3D11Buffer, ID3D11ShaderResourceView, usize)>,
}

fn blob(src: &str, entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Result<Vec<u8>> {
    let mut code = None;
    unsafe {
        D3DCompile(
            src.as_ptr() as _,
            src.len(),
            s!("snow"),
            None,
            None::<&ID3DInclude>,
            entry,
            target,
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &mut code,
            None,
        )?;
        let code: ID3DBlob = code.ok_or_else(windows::core::Error::empty)?;
        Ok(std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()).to_vec())
    }
}

impl Gfx {
    fn new() -> Result<Gfx> {
        let mut dev = None;
        let mut ctx = None;
        unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_SINGLETHREADED | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
        }
        let dev: ID3D11Device = dev.ok_or_else(windows::core::Error::empty)?;
        let ctx: ID3D11DeviceContext = ctx.ok_or_else(windows::core::Error::empty)?;
        let dxgi: IDXGIDevice = dev.cast()?;
        let factory: IDXGIFactory2 = unsafe { dxgi.GetAdapter()?.GetParent()? };
        let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi)? };
        let vs_code = blob(SHADER, s!("vs"), s!("vs_5_0"))?;
        let ps_code = blob(SHADER, s!("ps"), s!("ps_5_0"))?;
        let (vs, ps, blend, cb) = unsafe {
            let mut vs = None;
            dev.CreateVertexShader(&vs_code, None::<&ID3D11ClassLinkage>, Some(&mut vs))?;
            let mut ps = None;
            dev.CreatePixelShader(&ps_code, None::<&ID3D11ClassLinkage>, Some(&mut ps))?;
            // premultiplied alpha, as the swap chains are
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            dev.CreateBlendState(&bd, Some(&mut blend))?;
            let mut cb = None;
            dev.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut cb),
            )?;
            let e = windows::core::Error::empty;
            (vs.ok_or_else(e)?, ps.ok_or_else(e)?, blend.ok_or_else(e)?, cb.ok_or_else(e)?)
        };
        Ok(Gfx { dev, ctx, factory, dcomp, vs, ps, blend, cb, inst: None })
    }

    /// The instance buffer, grown to hold `n` quads.
    fn instances(&mut self, n: usize) -> Result<(ID3D11Buffer, ID3D11ShaderResourceView)> {
        if let Some((b, v, cap)) = &self.inst {
            if *cap >= n {
                return Ok((b.clone(), v.clone()));
            }
        }
        let cap = n.next_power_of_two().max(1024);
        let stride = std::mem::size_of::<Inst>() as u32;
        let mut b = None;
        let mut v = None;
        unsafe {
            self.dev.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: stride * cap as u32,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
                    StructureByteStride: stride,
                },
                None,
                Some(&mut b),
            )?;
            let b: ID3D11Buffer = b.ok_or_else(windows::core::Error::empty)?;
            self.dev.CreateShaderResourceView(&b, None, Some(&mut v))?;
            let v: ID3D11ShaderResourceView = v.ok_or_else(windows::core::Error::empty)?;
            self.inst = Some((b.clone(), v.clone(), cap));
            Ok((b, v))
        }
    }
}

// ---------------- one overlay per monitor ----------------

const CLASS: PCWSTR = w!("IsloSnow");

thread_local! {
    /// The PC is locked: nobody sees the desktop, so nothing is drawn.
    static LOCKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const WTS_SESSION_LOCK: usize = 7;
    const WTS_SESSION_UNLOCK: usize = 8;
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_WTSSESSION_CHANGE => {
            match wp.0 {
                WTS_SESSION_LOCK => LOCKED.with(|l| l.set(true)),
                WTS_SESSION_UNLOCK => LOCKED.with(|l| l.set(false)),
                _ => {}
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct Screen {
    rect: RECT,
    scale: f32,
    hwnd: HWND,
    chain: IDXGISwapChain1,
    rtv: ID3D11RenderTargetView,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    flakes: Vec<Flake>,
    spawn: f32,
    /// the whole monitor, and the monitor minus the taskbar
    full: RECT,
    work: RECT,
    /// Nothing to see on this monitor: a full-screen program is on it, or (on
    /// the desktop) apps cover the whole desktop. Its overlay is hidden and
    /// nothing is drawn for it.
    covered: bool,
    /// the overlay window is shown right now
    visible: bool,
}

impl Screen {
    fn new(g: &Gfx, mon: HMONITOR) -> Result<Screen> {
        // One pixel short of the monitor: Windows takes a topmost window that
        // covers a whole monitor for a full-screen app (and tells everyone,
        // Islo included, which would hide the island and pause the snow).
        let m = monitor_rect(mon);
        let rect = RECT { bottom: m.bottom - 1, ..m };
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: CLASS, ..Default::default() };
            RegisterClassW(&wc); // (fails harmlessly when it's already there)
            // Layered + transparent: clicks go to whatever is below. No
            // redirection bitmap: the pixels come only from the swap chain.
            let hwnd = CreateWindowExW(
                // (topmost or not is set when it's shown: see Scene::show)
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Islo snow"),
                WS_POPUP,
                rect.left,
                rect.top,
                w,
                h,
                None,
                None,
                Some(inst.into()),
                None,
            )?;
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
            let made = (|| -> Result<_> {
                let desc = DXGI_SWAP_CHAIN_DESC1 {
                    Width: w as u32,
                    Height: h as u32,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    Flags: 0,
                    ..Default::default()
                };
                let chain = g.factory.CreateSwapChainForComposition(&g.dev, &desc, None::<&IDXGIOutput>)?;
                let back: ID3D11Texture2D = chain.GetBuffer(0)?;
                let mut rtv = None;
                g.dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
                let rtv = rtv.ok_or_else(windows::core::Error::empty)?;
                let target = g.dcomp.CreateTargetForHwnd(hwnd, true)?;
                let visual = g.dcomp.CreateVisual()?;
                visual.SetContent(&chain)?;
                target.SetRoot(&visual)?;
                g.dcomp.Commit()?;
                Ok((chain, rtv, target, visual))
            })();
            let (chain, rtv, target, visual) = match made {
                Ok(m) => m,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            };
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            Ok(Screen {
                rect,
                scale: monitor_scale(mon),
                hwnd,
                chain,
                rtv,
                _target: target,
                _visual: visual,
                flakes: Vec::new(),
                spawn: 0.0,
                full: m,
                work: mi.rcWork,
                covered: false,
                visible: false,
            })
        }
    }

    fn contains_x(&self, x: f32) -> bool {
        x >= self.rect.left as f32 && x < self.rect.right as f32
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        unsafe {
            let _ = WTSUnRegisterSessionNotification(self.hwnd);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

// ---------------- flakes and drifts ----------------

#[derive(Clone, Copy)]
struct Flake {
    x: f32,
    y: f32,
    /// fall speed, logical px/s
    vy: f32,
    /// radius, physical px
    r: f32,
    /// 0 far .. 1 near: near flakes are bigger, faster, brighter, and only they land
    depth: f32,
    phase: f32,
    sway: f32,
    rot: f32,
    spin: f32,
    alpha: f32,
    crystal: bool,
    /// a push (from the pointer, or a shaken window), physical px/s, fades out
    kick: (f32, f32),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Key {
    Taskbar(isize),
    Window(isize),
    Icon(i32, i32),
    Decor(i32, i32),
}

/// Snow lying along one surface (a top edge), in columns `bin` px wide.
struct Pile {
    /// screen px: left of the first column, and the surface line
    x0: f32,
    y: f32,
    bin: f32,
    h: Vec<f32>,
    /// how high each column may draw: 0 where the surface is covered, less
    /// where a window just above leaves less room
    room: Vec<f32>,
    /// how high each column may grow (uneven, so a full drift isn't a ruler)
    cap: Vec<f32>,
    /// the surface's window rect, to notice it moving
    at: RECT,
    seen: bool,
    spill: f32,
    /// how far each column's surface is below `y` (an icon's picture has a
    /// shape; a window's or the taskbar's top is flat, all 0). NaN: nothing
    /// there for snow to lie on.
    base: Vec<f32>,
}

impl Pile {
    fn new(x0: f32, x1: f32, y: f32, bin: f32, max_h: f32, at: RECT, seed: u32) -> Pile {
        let n = (((x1 - x0) / bin).floor() as usize).max(1);
        let cap = (0..n)
            .map(|i| {
                let t = i as f32 * 0.19 + (seed % 997) as f32 * 0.013;
                max_h * (0.82 + 0.14 * (t.sin() * 0.75 + (t * 2.7).sin() * 0.25))
            })
            .collect();
        Pile { x0, y, bin, h: vec![0.0; n], room: vec![0.0; n], cap, at, seen: true, spill: 0.0, base: vec![0.0; n] }
    }

    /// Is there anything under column i (an icon's see-through gap isn't)?
    fn solid(&self, i: usize) -> bool {
        !self.base[i].is_nan()
    }

    /// The deepest column's surface below `y`.
    fn depth(&self) -> f32 {
        self.base.iter().copied().filter(|b| !b.is_nan()).fold(0.0, f32::max)
    }

    fn x1(&self) -> f32 {
        self.x0 + self.h.len() as f32 * self.bin
    }

    fn total(&self) -> f32 {
        self.h.iter().sum()
    }

    /// Snow at the column under x, smoothed into its neighbors.
    fn deposit(&mut self, x: f32, area: f32) {
        let i = ((x - self.x0) / self.bin) as isize;
        const K: [(isize, f32); 5] = [(-2, 0.1), (-1, 0.2), (0, 0.4), (1, 0.2), (2, 0.1)];
        for (o, w) in K {
            let j = i + o;
            if j >= 0 && (j as usize) < self.h.len() {
                let j = j as usize;
                if self.room[j] > 0.0 {
                    self.h[j] = (self.h[j] + area * w / self.bin).min(self.cap[j]);
                }
            }
        }
    }

    /// Snow slides until no slope is steeper than it can hold (the slope of
    /// the snow's top, so it slides off an icon's rounded shoulders and stays
    /// on its flatter top); what slides past the ends falls off (returned, as
    /// a height in px).
    fn settle(&mut self, dt: f32, melt: f32) -> f32 {
        let n = self.h.len();
        let steep = self.bin * 0.55;
        let mut lost = 0.0;
        for _ in 0..2 {
            for i in 0..n.saturating_sub(1) {
                if !self.solid(i) || !self.solid(i + 1) {
                    continue;
                }
                // how high the snow's top is in each column (up is more)
                let d = (self.h[i] - self.base[i]) - (self.h[i + 1] - self.base[i + 1]);
                if d.abs() > steep {
                    let (from, to) = if d > 0.0 { (i, i + 1) } else { (i + 1, i) };
                    let m = ((d.abs() - steep) * 0.5).min(self.h[from]);
                    self.h[from] -= m;
                    self.h[to] += m;
                }
            }
            // the ends (and the edges of gaps): nothing beside them holds the snow up
            for i in 0..n {
                let end = i == 0 || i + 1 == n || !self.solid(i - 1) || !self.solid(i + 1);
                if end && self.solid(i) && self.h[i] > steep {
                    let m = (self.h[i] - steep) * 0.5;
                    self.h[i] -= m;
                    lost += m;
                }
            }
        }
        for (h, cap) in self.h.iter_mut().zip(&self.cap) {
            *h = (*h - melt * dt).clamp(0.0, *cap);
        }
        lost
    }

    /// The same snow over a new width (the window was resized).
    fn resample(&mut self, x0: f32, x1: f32, max_h: f32, seed: u32) {
        let old = std::mem::take(&mut self.h);
        let mut p = Pile::new(x0, x1, self.y, self.bin, max_h, self.at, seed);
        let n = p.h.len();
        for (i, h) in p.h.iter_mut().enumerate() {
            let j = ((i as f32 + 0.5) / n as f32 * old.len() as f32) as usize;
            *h = old.get(j).copied().unwrap_or(0.0);
        }
        p.room = vec![0.0; n];
        *self = Pile { spill: self.spill, ..p };
        // (the scan gives a shaped surface its base again)
    }
}

/// A tiny random number generator (xorshift): nothing here needs better.
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
}

// ---------------- the scene ----------------

/// A surface found by a scan: where snow could lie, and how much room it has.
struct Surface {
    key: Key,
    x0: f32,
    x1: f32,
    y: f32,
    max_h: f32,
    at: RECT,
    /// per column (`bin` wide): how far the surface is below `y` (NaN: none);
    /// empty for a flat top
    base: Vec<f32>,
}

struct Scene {
    gfx: Gfx,
    screens: Vec<Screen>,
    monitors: Vec<(RECT, u32)>,
    piles: HashMap<Key, Pile>,
    rng: Rng,
    t: f32,
    shown: bool,
    /// shown on the desktop (behind apps) rather than over everything
    desktop: bool,
    frames: u32,
    beat: Instant,
    last_scan: Instant,
    icons: std::sync::Arc<Mutex<Vec<Icon>>>,
    icons_want: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// failed frames in a row, and when the device was last checked
    failures: u32,
    checked: Instant,
    cursor: (f32, f32),
    /// the window you're using, kept clear of flakes (screen px), and how
    /// far flakes take to fade out at its edge
    clear: Option<(RECT, f32)>,
}

impl Scene {
    fn new(gfx: Gfx, watch: &IconWatch) -> Scene {
        let seed = (Instant::now().elapsed().as_nanos() as u32) ^ std::process::id().wrapping_mul(2654435761) ^ 0x9e37_79b9;
        let mut s = Scene {
            gfx,
            screens: Vec::new(),
            monitors: Vec::new(),
            piles: HashMap::new(),
            rng: Rng(seed | 1),
            t: 0.0,
            shown: false,
            desktop: true,
            frames: 0,
            beat: Instant::now(),
            last_scan: Instant::now() - Duration::from_secs(10),
            icons: watch.icons.clone(),
            icons_want: watch.want.clone(),
            failures: 0,
            checked: Instant::now(),
            cursor: (0.0, 0.0),
            clear: None,
        };
        s.build_screens();
        s
    }

    fn build_screens(&mut self) {
        self.screens.clear();
        self.monitors = monitor_list();
        for &(r, _) in &self.monitors.clone() {
            let mon = unsafe { MonitorFromPoint(POINT { x: r.left + 1, y: r.top + 1 }, MONITOR_DEFAULTTONEAREST) };
            if let Ok(s) = Screen::new(&self.gfx, mon) {
                self.screens.push(s);
            }
        }
        set_overlays(self.screens.iter().map(|s| s.hwnd.0 as isize).collect());
        self.shown = false;
    }

    /// Show or hide all the snow. Returns true if an overlay just came up.
    fn show(&mut self, on: bool) -> bool {
        self.shown = on;
        self.apply_visibility()
    }

    /// Each overlay is up while the snow is shown and its monitor isn't
    /// covered. Returns true if one just came up (on top of everything when
    /// in front of windows: the island then goes back over it).
    fn apply_visibility(&mut self) -> bool {
        let mut showed = false;
        let (shown, desktop) = (self.shown, self.desktop);
        for s in &mut self.screens {
            let want = shown && !s.covered;
            if want == s.visible {
                continue;
            }
            log(&format!("overlay {:?} {}", s.rect, if want { "shown" } else { "hidden" }));
            s.visible = want;
            unsafe {
                if !want {
                    let _ = ShowWindow(s.hwnd, SW_HIDE);
                } else if !desktop {
                    let _ = SetWindowPos(s.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    showed = true;
                } else {
                    showed = true;
                }
            }
        }
        if showed && desktop {
            self.onto_desktop(true);
        }
        showed && !desktop
    }

    /// On the desktop: the overlays sit right above the wallpaper and icons,
    /// below every app. Something can end up between them and the desktop (a
    /// window sent to the back): put them back (checked on every scan).
    fn onto_desktop(&self, showing: bool) {
        let ours: Vec<HWND> = self.screens.iter().filter(|s| s.visible).map(|s| s.hwnd).collect();
        if ours.is_empty() {
            return;
        }
        let Some(desk) = desktop_window() else { return };
        unsafe {
            // the first window above the desktop that isn't ours
            let mut above = GetWindow(desk, GW_HWNDPREV).ok();
            let mut ok = true;
            while let Some(h) = above {
                if !ours.contains(&h) {
                    break;
                }
                above = GetWindow(h, GW_HWNDPREV).ok();
            }
            // already in place: every overlay is between the desktop and that window
            let mut h = GetWindow(desk, GW_HWNDPREV).ok();
            let mut seen = 0;
            while let Some(w) = h {
                if Some(w) == above {
                    break;
                }
                if ours.contains(&w) {
                    seen += 1;
                }
                h = GetWindow(w, GW_HWNDPREV).ok();
            }
            if seen != ours.len() {
                ok = false;
            }
            if ok && !showing {
                return;
            }
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | if showing { SWP_SHOWWINDOW } else { SET_WINDOW_POS_FLAGS(0) };
            for &w in &ours {
                let _ = SetWindowPos(w, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                // "after" a window is just below it; a topmost one (no app open)
                // would drag ours up with it, so then: the top of the normal band
                let after = match above {
                    Some(a) if WINDOW_EX_STYLE(GetWindowLongW(a, GWL_EXSTYLE) as u32).contains(WS_EX_TOPMOST) => HWND_TOP,
                    Some(a) => a,
                    None => HWND_TOP,
                };
                let _ = SetWindowPos(w, Some(after), 0, 0, 0, 0, flags);
            }
        }
    }

    fn run(&mut self, rx: &Receiver<Cmd>, opt: &mut Options, paused: &mut bool, notify: &dyn Fn(Event)) -> Exit {
        let mut last = Instant::now();
        loop {
            pump();
            loop {
                match rx.try_recv() {
                    Ok(Cmd::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return Exit::Stop,
                    Ok(Cmd::Options(o)) => {
                        *opt = o;
                        self.last_scan = Instant::now() - Duration::from_secs(10);
                        if o.desktop != self.desktop {
                            self.show(false);
                            self.desktop = o.desktop;
                        }
                    }
                    Ok(Cmd::Pause(p)) => *paused = p,
                    Ok(Cmd::Rescan) => self.last_scan = Instant::now() - Duration::from_secs(10),
                    Ok(Cmd::Footprint(x, y)) => self.footprint(x, y),
                    Err(_) => break,
                }
            }
            self.desktop = opt.desktop;
            // Is the device still there, and Windows' compositor still ours? It
            // can reset (a long full-screen session, a display or graphics
            // switch) without a word: then the overlays show nothing. Rebuild.
            if self.checked.elapsed() > Duration::from_secs(1) {
                self.checked = Instant::now();
                if !self.healthy() {
                    log("device or compositor lost: rebuilding");
                    return Exit::Lost;
                }
            }
            if *paused || LOCKED.with(|l| l.get()) {
                set_drifts(Vec::new());
                self.show(false);
                // asleep until told otherwise (or a moment passes: the lock screen ends by itself)
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => return Exit::Stop,
                    Ok(Cmd::Options(o)) => *opt = o,
                    Ok(Cmd::Pause(p)) => *paused = p,
                    Ok(Cmd::Rescan) | Ok(Cmd::Footprint(..)) | Err(RecvTimeoutError::Timeout) => {}
                }
                last = Instant::now();
                continue;
            }
            let now = Instant::now();
            let dt = (now - last).as_secs_f32().min(0.05);
            last = now;
            if now - self.beat > Duration::from_secs(3) {
                self.beat = now;
                log(&format!(
                    "beat shown={} paused={} screens={:?} flakes={} piles={}",
                    self.shown,
                    *paused,
                    self.screens.iter().map(|s| (s.covered, s.visible, s.flakes.len())).collect::<Vec<_>>(),
                    self.screens.iter().map(|s| s.flakes.len()).sum::<usize>(),
                    self.piles.len()
                ));
            }
            if now - self.last_scan > Duration::from_millis(300) {
                self.last_scan = now;
                if monitor_list() != self.monitors {
                    self.build_screens();
                }
                self.scan(opt);
                if self.shown {
                    if self.apply_visibility() {
                        notify(Event::Ready);
                    }
                    if self.desktop {
                        self.onto_desktop(false);
                    }
                }
            }
            if self.shown && self.screens.iter().all(|s| s.covered) {
                // every monitor is covered: nothing to see, nothing to draw
                // (the drifts wait; a look again on the next scan)
                set_drifts(Vec::new());
                match rx.recv_timeout(Duration::from_millis(300)) {
                    Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => return Exit::Stop,
                    Ok(Cmd::Options(o)) => {
                        if o.desktop != self.desktop {
                            self.show(false);
                        }
                        *opt = o;
                        self.last_scan = Instant::now() - Duration::from_secs(10);
                    }
                    Ok(Cmd::Pause(p)) => *paused = p,
                    Ok(Cmd::Rescan) => self.last_scan = Instant::now() - Duration::from_secs(10),
                    Ok(Cmd::Footprint(..)) | Err(RecvTimeoutError::Timeout) => {}
                }
                last = Instant::now();
                continue;
            }
            self.step(dt, opt);
            self.frames = self.frames.wrapping_add(1);
            if self.frames % 6 == 0 {
                self.share_drifts();
            }
            match self.render() {
                Ok(()) => self.failures = 0,
                Err(e) => {
                    log(&format!("render failed: {e:?}"));
                    self.failures += 1;
                    // a lost device, or frames that keep failing: start over
                    if e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET || self.failures > 30 {
                        return Exit::Lost;
                    }
                }
            }
            if !self.shown && self.show(true) {
                // up and drawn, on top: the island goes back over the overlays
                notify(Event::Ready);
            }
            // In step with the compositor, at most about 60-75 frames a second
            // (a 144 or 165 Hz screen gets every second or third frame).
            unsafe {
                let _ = DwmFlush();
                while last.elapsed() < Duration::from_millis(13) {
                    if DwmFlush().is_err() {
                        std::thread::sleep(Duration::from_millis(4));
                    }
                }
            }
        }
    }

    fn healthy(&self) -> bool {
        unsafe {
            self.gfx.dev.GetDeviceRemovedReason().is_ok() && self.gfx.dcomp.CheckDeviceState().is_ok_and(|ok| ok.as_bool())
        }
    }

    /// Share the taskbar drifts on shown monitors (see `drift_at`).
    fn share_drifts(&self) {
        let mut v = Vec::new();
        for (k, p) in &self.piles {
            if !matches!(k, Key::Taskbar(_)) {
                continue;
            }
            let shown = self.screens.iter().any(|s| s.visible && p.x0 < s.rect.right as f32 && p.x1() > s.rect.left as f32);
            if !shown {
                continue;
            }
            let h: Vec<f32> = p.h.iter().zip(&p.room).map(|(h, r)| if *r > 0.0 { h.min(*r) } else { 0.0 }).collect();
            v.push((p.x0, p.y, p.bin, h));
        }
        set_drifts(v);
    }

    /// A boot print in the taskbar's drift at (x, y): the snow there is pressed
    /// down (and fills back in as more lands).
    fn footprint(&mut self, x: f32, y: f32) {
        for (k, p) in self.piles.iter_mut() {
            if !matches!(k, Key::Taskbar(_)) || x < p.x0 || x >= p.x1() || (y - p.y).abs() > 80.0 {
                continue;
            }
            let i = ((x - p.x0) / p.bin) as isize;
            for (o, keep) in [(-2, 0.8), (-1, 0.6), (0, 0.45), (1, 0.6), (2, 0.8)] {
                let j = i + o;
                if j >= 0 && (j as usize) < p.h.len() {
                    p.h[j as usize] *= keep;
                }
            }
        }
    }

    // ---- where snow can lie ----

    fn scan(&mut self, opt: &Options) {
        let wins = top_windows();
        // In front-to-back order: each surface is checked against the windows
        // in front of it, then joins them.
        let mut fronts: Vec<RECT> = Vec::new();
        let mut found: Vec<(Surface, Vec<f32>)> = Vec::new();
        // On the desktop, the snow is behind every app: a drift shows only
        // where no window at all covers it (not only the ones in front).
        let all: Vec<(isize, RECT)> = wins.iter().filter(|w| w.occludes).map(|w| (w.hwnd, w.rect)).collect();
        // A program over a whole monitor (full screen, or borderless and as big
        // as the screen) hides the snow there; on the desktop, so does any app
        // window over the whole desktop (a maximized one).
        let over = |w: &Win, r: RECT| {
            w.kind == WinKind::Normal && w.rect.left <= r.left + 2 && w.rect.top <= r.top + 2 && w.rect.right >= r.right - 2 && w.rect.bottom >= r.bottom - 2
        };
        for s in &mut self.screens {
            let (full, work) = (s.full, s.work);
            s.covered = if opt.desktop {
                wins.iter().any(|w| over(w, work))
            } else {
                opt.fullscreen && wins.iter().any(|w| over(w, full))
            };
        }
        for w in &wins {
            let mon = self.monitor_of(&w.rect);
            let scale = mon.map(|m| m.1).unwrap_or(1.0);
            let mtop = mon.map(|m| m.0.top).unwrap_or(i32::MIN) as f32;
            let surf = match w.kind {
                WinKind::Taskbar if opt.taskbar => {
                    // only along a bottom taskbar's top edge (and not while it's tucked away)
                    let r = w.rect;
                    let m = mon.map(|m| m.0);
                    let bottom = m.is_some_and(|m| r.bottom >= m.bottom - 2 && r.top < m.bottom - 8);
                    (bottom && r.right - r.left > r.bottom - r.top).then(|| Surface {
                        key: Key::Taskbar(w.hwnd),
                        x0: r.left as f32,
                        x1: r.right as f32,
                        y: r.top as f32,
                        max_h: 15.0 * scale,
                        at: r,
                        base: Vec::new(),
                    })
                }
                WinKind::Normal if opt.windows => {
                    let r = w.rect;
                    let big = (r.right - r.left) as f32 >= 160.0 * scale && (r.bottom - r.top) as f32 >= 90.0 * scale;
                    (big && r.top as f32 > mtop + 6.0).then(|| Surface {
                        key: Key::Window(w.hwnd),
                        x0: r.left as f32 + 4.0 * scale,
                        x1: r.right as f32 - 4.0 * scale,
                        y: r.top as f32,
                        max_h: 9.0 * scale,
                        at: r,
                        base: Vec::new(),
                    })
                }
                _ => None,
            };
            if let Some(s) = surf {
                let room = if opt.desktop {
                    let others: Vec<RECT> = all.iter().filter(|(h, _)| *h != w.hwnd).map(|(_, r)| *r).collect();
                    self.room_for(&s, &others, mtop, scale)
                } else {
                    self.room_for(&s, &fronts, mtop, scale)
                };
                found.push((s, room));
            }
            if w.occludes {
                fronts.push(w.rect);
            }
        }
        if opt.icons {
            self.icons_want.store(true, std::sync::atomic::Ordering::Relaxed);
            let icons = self.icons.lock().map(|i| i.clone()).unwrap_or_default();
            for icon in icons {
                let r = icon.rect;
                let mon = self.monitor_of(&r);
                let scale = mon.map(|m| m.1).unwrap_or(1.0);
                let mtop = mon.map(|m| m.0.top).unwrap_or(i32::MIN) as f32;
                // the picture's top, column by column: snow lies on its shape
                let bin = (3.0 * scale).round().max(2.0);
                let n = (((r.right - r.left) as f32 / bin).floor() as usize).max(1);
                let base = (0..n)
                    .map(|i| {
                        // the picture under the column's middle (a column half
                        // over a round edge would otherwise stick out past it)
                        let mid = ((i as f32 + 0.5) * bin) as usize;
                        icon.edge.get(mid).copied().flatten().unwrap_or(f32::NAN)
                    })
                    .collect();
                let s = Surface {
                    key: Key::Icon(r.left, r.top),
                    x0: r.left as f32,
                    x1: r.left as f32 + n as f32 * bin,
                    y: r.top as f32,
                    max_h: 6.0 * scale,
                    at: r,
                    base,
                };
                // the desktop is behind every window
                let room = self.room_for(&s, &fronts, mtop, scale);
                found.push((s, room));
            }
        } else {
            self.icons_want.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        // the decorations on the taskbar: in front of every window (behind them
        // all on the desktop), snow lies along each one's outline
        if opt.taskbar {
            let decor = DECOR.lock().map(|d| d.clone()).unwrap_or_default();
            for (r, edge) in decor {
                let mon = self.monitor_of(&r);
                let scale = mon.map(|m| m.1).unwrap_or(1.0);
                let mtop = mon.map(|m| m.0.top).unwrap_or(i32::MIN) as f32;
                // (the same columns as the pile and `room_for` use)
                let bin = (3.0 * scale).round().max(2.0);
                let n = (((r.right - r.left) as f32 / bin).floor() as usize).max(1);
                let base = (0..n).map(|i| edge.get(((i as f32 + 0.5) * bin) as usize).copied().flatten().unwrap_or(f32::NAN)).collect();
                let s = Surface {
                    key: Key::Decor(r.left, r.top),
                    x0: r.left as f32,
                    x1: r.left as f32 + n as f32 * bin,
                    y: r.top as f32,
                    max_h: 4.0 * scale,
                    at: r,
                    base,
                };
                let room = self.room_for(&s, if opt.desktop { &fronts } else { &[] }, mtop, scale);
                found.push((s, room));
            }
        }

        for p in self.piles.values_mut() {
            p.seen = false;
        }
        for (s, room) in found {
            let bin = (3.0 * self.scale_at(s.x0, s.y)).round().max(2.0);
            if s.x1 - s.x0 < bin * 3.0 {
                continue;
            }
            let seed = match s.key {
                Key::Taskbar(h) | Key::Window(h) => h as u32,
                Key::Icon(x, y) | Key::Decor(x, y) => (x as u32).wrapping_mul(31) ^ y as u32,
            };
            let p = self.piles.entry(s.key).or_insert_with(|| Pile::new(s.x0, s.x1, s.y, bin, s.max_h, s.at, seed));
            if (p.x1() - s.x1).abs() > bin || (p.x0 - s.x0).abs() > 0.5 || (p.y - s.y).abs() > 0.5 {
                // moved or resized since the last frame noticed: follow it
                p.resample(s.x0, s.x1, s.max_h, seed);
                p.y = s.y;
            }
            p.at = s.at;
            p.seen = true;
            // the room and the shape, column by column (bins can differ by one if the width just changed)
            let n = p.h.len();
            p.room = (0..n).map(|i| room.get(i * room.len() / n.max(1)).copied().unwrap_or(0.0)).collect();
            p.base = if s.base.is_empty() {
                vec![0.0; n]
            } else {
                (0..n).map(|i| s.base.get(i * s.base.len() / n.max(1)).copied().unwrap_or(f32::NAN)).collect()
            };
            for i in 0..n {
                if p.base[i].is_nan() {
                    p.h[i] = 0.0; // nothing there to hold snow
                }
            }
        }
        // gone (closed, minimized, another desktop, turned off): the snow falls
        let gone: Vec<Key> = self.piles.iter().filter(|(_, p)| !p.seen).map(|(k, _)| *k).collect();
        for k in gone {
            if let Some(p) = self.piles.remove(&k) {
                if !matches!(k, Key::Icon(..)) {
                    self.shake(p.x0, p.y, p.bin, &p.h, (0.0, 0.0));
                }
            }
        }
    }

    /// How high snow can stand on each column of a surface: 0 where a window
    /// in front covers the edge, less where one hangs just above it.
    fn room_for(&self, s: &Surface, fronts: &[RECT], mtop: f32, scale: f32) -> Vec<f32> {
        let bin = (3.0 * scale).round().max(2.0);
        let n = (((s.x1 - s.x0) / bin).floor() as usize).max(1);
        // each column's surface (a shaped one varies; NaN: nothing to lie on)
        let ys: Vec<f32> = (0..n).map(|i| s.y + if s.base.is_empty() { 0.0 } else { s.base.get(i).copied().unwrap_or(f32::NAN) }).collect();
        let mut room: Vec<f32> = ys.iter().map(|y| if y.is_nan() { 0.0 } else { s.max_h.min(y - mtop).max(0.0) }).collect();
        let deepest = ys.iter().copied().filter(|y| !y.is_nan()).fold(s.y, f32::max);
        for f in fronts {
            let (fl, fr, ft, fb) = (f.left as f32, f.right as f32, f.top as f32, f.bottom as f32);
            if fr <= s.x0 || fl >= s.x1 || ft > deepest || fb < s.y - s.max_h - 2.0 {
                continue;
            }
            for (i, r) in room.iter_mut().enumerate() {
                let x = s.x0 + (i as f32 + 0.5) * bin;
                let y = ys[i];
                if x < fl || x >= fr || y.is_nan() || ft > y || fb < y - s.max_h - 2.0 {
                    continue;
                }
                if fb > y - 1.0 {
                    *r = 0.0; // the edge itself is covered
                } else {
                    *r = r.min(y - fb);
                }
            }
        }
        for r in &mut room {
            if *r < 2.0 {
                *r = 0.0;
            }
        }
        room
    }

    fn monitor_of(&self, r: &RECT) -> Option<(RECT, f32)> {
        let cx = (r.left + r.right) / 2;
        self.monitors
            .iter()
            .find(|(m, _)| cx >= m.left && cx < m.right && r.top >= m.top - 1 && r.top < m.bottom)
            .or_else(|| self.monitors.iter().find(|(m, _)| cx >= m.left && cx < m.right))
            .map(|(m, dpi)| (*m, *dpi as f32 / 96.0))
    }

    fn scale_at(&self, x: f32, y: f32) -> f32 {
        self.monitors
            .iter()
            .find(|(m, _)| x >= m.left as f32 && x < m.right as f32 && y >= m.top as f32 && y < m.bottom as f32)
            .map(|(_, d)| *d as f32 / 96.0)
            .unwrap_or(1.0)
    }

    /// Snow comes off a pile (a window moved or closed, the pointer swept
    /// it): columns of height `h` (from `x0`, `bin` wide, standing on `y`)
    /// become falling flakes, thrown along `vel`.
    fn shake(&mut self, x0: f32, y: f32, bin: f32, h: &[f32], vel: (f32, f32)) {
        let scale = self.scale_at(x0, y);
        let mut budget = 160;
        for (i, h) in h.iter().enumerate() {
            let amount = h * bin;
            // one flake for about every 10 px² that comes off
            let mut n = (amount / (10.0 * scale * scale)).round() as i32;
            while n > 0 && budget > 0 {
                n -= 1;
                budget -= 1;
                let x = x0 + (i as f32 + self.rng.next()) * bin;
                let y = y - self.rng.next() * h;
                let mut f = self.flake(scale, x, y);
                f.depth = 0.3; // in front, but these don't land again on the same pile
                f.kick = (vel.0 * 0.4 + self.rng.range(-40.0, 40.0) * scale, vel.1 * 0.3);
                if let Some(s) = self.screens.iter_mut().find(|s| s.contains_x(x)) {
                    s.flakes.push(f);
                }
            }
        }
    }

    fn flake(&mut self, scale: f32, x: f32, y: f32) -> Flake {
        let depth = self.rng.next();
        let crystal = depth > 0.72 && self.rng.next() < 0.14;
        let r = if crystal { self.rng.range(4.5, 6.5) } else { 1.0 + 2.6 * depth } * scale;
        Flake {
            x,
            y,
            vy: 20.0 + 42.0 * depth + self.rng.range(0.0, 10.0),
            r,
            depth,
            phase: self.rng.range(0.0, std::f32::consts::TAU),
            sway: self.rng.range(4.0, 14.0),
            rot: self.rng.range(0.0, 6.28),
            spin: self.rng.range(-0.8, 0.8),
            alpha: 0.45 + 0.5 * depth,
            crystal,
            kick: (0.0, 0.0),
        }
    }

    // ---- one step of the simulation ----

    fn wind(&self, opt: &Options) -> f32 {
        let base = [0.0, 16.0, 38.0][opt.wind.clamp(0, 2) as usize];
        let t = self.t;
        let slow = 0.55 + 0.45 * (t * 0.11).sin();
        let gust = 0.6 * (t * 0.29 + 1.3).sin() * (t * 0.07).sin().max(0.0);
        base * (slow + gust) + 3.0 * (t * 0.23).sin()
    }

    fn step(&mut self, dt: f32, opt: &Options) {
        self.t += dt;
        let wind = self.wind(opt);
        let per = [16000.0, 7000.0, 2600.0][opt.amount.clamp(0, 2) as usize];
        // a blizzard falls a little faster; then the speed setting (slow drifts
        // down like big soft flakes, fast like a squall). More come in when
        // they fall faster, so there are as many on screen either way.
        let fast = (if opt.amount >= 2 { 1.35 } else { 1.0 }) * [0.5, 1.0, 1.6][opt.speed.clamp(0, 2) as usize];

        // the pointer, and how fast it moves
        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let cur = (pt.x as f32, pt.y as f32);
        let cvel = if dt > 0.0 { ((cur.0 - self.cursor.0) / dt, (cur.1 - self.cursor.1) / dt) } else { (0.0, 0.0) };
        self.cursor = cur;
        let cspeed = (cvel.0 * cvel.0 + cvel.1 * cvel.1).sqrt();

        // windows carry their snow, and shake it off as they move
        self.follow(dt);

        // the window you're using: flakes pass behind it (followed every
        // frame, so the clear area moves with a window you drag)
        self.clear = if opt.focus && !opt.desktop {
            focused_window(opt.max_clear).map(|r| {
                let scale = self.scale_at((r.left + r.right) as f32 / 2.0, (r.top + r.bottom) as f32 / 2.0);
                (r, 8.0 * scale)
            })
        } else {
            None
        };

        // the pointer brushes through drifts
        if opt.sweep && cspeed > 60.0 {
            let mut swept: Vec<(f32, f32, f32, Vec<f32>)> = Vec::new();
            let scale = self.scale_at(cur.0, cur.1);
            let reach = 12.0 * scale;
            for p in self.piles.values_mut() {
                if cur.0 < p.x0 - reach || cur.0 > p.x1() + reach || cur.1 > p.y + p.depth() + 3.0 * scale || cur.1 < p.y - 20.0 * scale {
                    continue;
                }
                let mut took = vec![0.0; p.h.len()];
                let mut any = false;
                for i in 0..p.h.len() {
                    let x = p.x0 + (i as f32 + 0.5) * p.bin;
                    let dx = (x - cur.0).abs();
                    if dx < reach && p.solid(i) && cur.1 >= p.y + p.base[i] - p.h[i].min(p.room[i]) - 4.0 * scale && p.room[i] > 0.0 {
                        let k = 1.0 - dx / reach;
                        let m = p.h[i] * k;
                        p.h[i] -= m;
                        took[i] = m;
                        any |= m > 0.05;
                    }
                }
                if any {
                    swept.push((p.x0, p.y, p.bin, took));
                }
            }
            for (x0, y, bin, h) in swept {
                self.shake(x0, y, bin, &h, cvel);
            }
        }

        let mut spills: Vec<(f32, f32, f32)> = Vec::new();
        for p in self.piles.values_mut() {
            // a full drift melts away in about five minutes once the snow stops
            let lost = p.settle(dt, 0.009 * p.bin);
            p.spill += lost * p.bin;
            if p.spill > 14.0 {
                // a little snow trickles off the end of the drift
                p.spill = 0.0;
                let left = p.h[0] >= p.h[p.h.len() - 1];
                spills.push((if left { p.x0 - 1.0 } else { p.x1() + 1.0 }, p.y - 2.0, if left { -1.0 } else { 1.0 }));
            }
        }
        for (x, y, dir) in spills {
            let scale = self.scale_at(x, y);
            let mut f = self.flake(scale, x, y);
            f.depth = 0.3;
            f.r = 1.6 * scale;
            f.alpha = 0.9;
            f.crystal = false;
            f.kick = (dir * 25.0 * scale, 0.0);
            if let Some(s) = self.screens.iter_mut().find(|s| s.contains_x(x)) {
                s.flakes.push(f);
            }
        }

        // the piles near each screen, for landing
        let keys: Vec<Key> = self.piles.keys().copied().collect();
        let mut screens = std::mem::take(&mut self.screens);
        for s in &mut screens {
            let (l, t, r, b) = (s.rect.left as f32, s.rect.top as f32, s.rect.right as f32, s.rect.bottom as f32);
            let w = r - l;
            let sc = s.scale;
            // keep the screen's share of snow falling: new flakes come in at the top
            let target = ((w / sc) * ((b - t) / sc) / per).min(1400.0);
            let life = ((b - t) / sc) / 45.0;
            s.spawn += target / life * 1.4 * dt * fast;
            while s.spawn >= 1.0 {
                s.spawn -= 1.0;
                if (s.flakes.len() as f32) < target {
                    // upwind gets a little extra so a steady wind doesn't leave a bare edge
                    let x = l + self.rng.range(-0.15, 1.15) * w;
                    let mut f = self.flake(sc, x, t);
                    f.y = t - f.r * 2.0 - self.rng.next() * 30.0 * sc;
                    s.flakes.push(f);
                }
            }
            let near: Vec<Key> = keys
                .iter()
                .copied()
                .filter(|k| self.piles.get(k).is_some_and(|p| p.x1() > l && p.x0 < r && p.y + p.depth() > t && p.y <= b + 1.0))
                .collect();
            let mut i = 0;
            while i < s.flakes.len() {
                let f = &mut s.flakes[i];
                let py = f.y;
                let drift = wind * (0.35 + 0.65 * f.depth) + f.sway * (self.t * 0.9 + f.phase).cos();
                f.x += (drift * sc * fast) * dt + f.kick.0 * dt;
                f.y += f.vy * sc * fast * dt + f.kick.1 * dt;
                let fade = (-2.2 * dt).exp();
                f.kick = (f.kick.0 * fade, f.kick.1 * fade);
                f.rot += f.spin * dt;
                // the pointer pushes flakes aside
                if opt.sweep && cspeed > 30.0 {
                    let (dx, dy) = (f.x - cur.0, f.y - cur.1);
                    let d2 = dx * dx + dy * dy;
                    let rr = 46.0 * sc;
                    if d2 < rr * rr {
                        let k = (1.0 - d2.sqrt() / rr) * 0.35 * dt * 60.0;
                        f.kick.0 += (cvel.0 * 0.5 + dx * 3.0) * k * 0.2;
                        f.kick.1 += (cvel.1 * 0.3 + dy * 2.0) * k * 0.2;
                    }
                }
                // wrap round the sides so a wind never empties the screen
                if f.x < l - 0.2 * w {
                    f.x += 1.4 * w;
                } else if f.x > r + 0.2 * w {
                    f.x -= 1.4 * w;
                }
                let mut gone = f.y - f.r > b;
                if !gone && f.depth > 0.45 {
                    let (fx, fy, fr) = (f.x, f.y, f.r);
                    for k in &near {
                        let Some(p) = self.piles.get_mut(k) else { continue };
                        if fx < p.x0 || fx >= p.x1() {
                            continue;
                        }
                        let j = (((fx - p.x0) / p.bin) as usize).min(p.h.len() - 1);
                        if p.room[j] <= 0.0 {
                            continue;
                        }
                        let top = p.y + p.base[j] - p.h[j].min(p.room[j]);
                        if py + fr * 0.5 <= top && fy + fr * 0.5 >= top {
                            // fluffy: a landed flake stands a little taller than it was
                            p.deposit(fx, std::f32::consts::PI * fr * fr * 1.1);
                            gone = true;
                            break;
                        }
                    }
                }
                if gone {
                    s.flakes.swap_remove(i);
                } else {
                    i += 1;
                }
            }
        }
        self.screens = screens;
    }

    /// Windows with snow on them: where are they this frame? A move carries
    /// the snow along and shakes some of it off; resizes wait for the scan.
    fn follow(&mut self, dt: f32) {
        let mut shaken: Vec<(f32, f32, f32, Vec<f32>, (f32, f32))> = Vec::new();
        for (k, p) in self.piles.iter_mut() {
            let Key::Window(h) = *k else { continue };
            if p.total() < 0.5 {
                continue;
            }
            let mut r = RECT::default();
            if unsafe { GetWindowRect(HWND(h as _), &mut r) }.is_err() {
                continue;
            }
            // (GetWindowRect includes the invisible resize border; compare like with like)
            let raw = window_rect_raw(&p.at, HWND(h as _));
            if r == raw {
                continue;
            }
            let (dx, dy) = ((r.left - raw.left) as f32, (r.top - raw.top) as f32);
            let same_size = r.right - r.left == raw.right - raw.left && r.bottom - r.top == raw.bottom - raw.top;
            if !same_size {
                continue;
            }
            // A gentle drag keeps most of the snow; a shake throws it off.
            let scale = p.bin / 3.0;
            let speed = (dx * dx + dy * dy).sqrt() / dt.max(0.004) / scale;
            let rate = ((speed - 300.0) / 1200.0).clamp(0.0, 4.0);
            let part = 1.0 - (-rate * dt.max(0.004)).exp();
            let off: Vec<f32> = p.h.iter().map(|h| h * part).collect();
            let lim = 1500.0 * scale;
            let vel = ((dx / dt.max(0.004)).clamp(-lim, lim), (dy / dt.max(0.004)).clamp(-lim, lim));
            shaken.push((p.x0, p.y, p.bin, off, vel));
            for h in &mut p.h {
                *h *= 1.0 - part;
            }
            p.x0 += dx;
            p.y += dy;
            p.at = RECT { left: p.at.left + dx as i32, top: p.at.top + dy as i32, right: p.at.right + dx as i32, bottom: p.at.bottom + dy as i32 };
        }
        for (x0, y, bin, h, v) in shaken {
            self.shake(x0, y, bin, &h, v);
        }
    }

    // ---- drawing ----

    fn render(&mut self) -> Result<()> {
        let mut quads: Vec<Inst> = Vec::new();
        for si in 0..self.screens.len() {
            quads.clear();
            let s = &self.screens[si];
            if !s.visible {
                continue;
            }
            let (l, t) = (s.rect.left as f32, s.rect.top as f32);
            let (w, h) = ((s.rect.right - s.rect.left) as f32, (s.rect.bottom - s.rect.top) as f32);
            for p in self.piles.values() {
                if p.x1() <= l || p.x0 >= l + w || p.y + p.depth() <= t || p.y > t + h + 1.0 {
                    continue;
                }
                let n = p.h.len();
                let shown = |i: usize| if p.room[i] > 0.0 && p.solid(i) { p.h[i].min(p.room[i]) } else { 0.0 };
                // a column's edge meets its neighbor's snow halfway, measured
                // from its own surface (a shaped surface steps up and down)
                let edge = |i: usize, j: Option<usize>, c: f32| -> f32 {
                    match j {
                        Some(j) if p.solid(j) && shown(j) > 0.0 => {
                            let mine = p.base[i] - c;
                            let theirs = p.base[j] - shown(j);
                            (p.base[i] - (mine + theirs) * 0.5).clamp(0.0, c + p.bin * 2.0)
                        }
                        _ => c * 0.35,
                    }
                };
                for i in 0..n {
                    let c = shown(i);
                    if c < 0.3 {
                        continue;
                    }
                    let lh = edge(i, i.checked_sub(1), c);
                    let rh = edge(i, (i + 1 < n).then_some(i + 1), c);
                    let x0 = p.x0 + i as f32 * p.bin - l;
                    let top = lh.max(rh).max(c) + 1.0;
                    let floor = p.y + p.base[i] - t;
                    quads.push(Inst { rect: [x0, floor - top, x0 + p.bin, floor], p: [2.0, 0.97, lh, rh] });
                }
            }
            for f in &s.flakes {
                let (x, y) = (f.x - l, f.y - t);
                let e = if f.crystal { f.r + 1.0 } else { f.r * 1.6 + 1.0 };
                if x < -e || y < -e || x > w + e || y > h + e {
                    continue;
                }
                // behind the window you're using: faded out as it nears the window
                let alpha = f.alpha * self.clear.map_or(1.0, |(r, fade)| clear_fade(&r, fade + e, f.x, f.y));
                if alpha < 0.01 {
                    continue;
                }
                let kind = if f.crystal { 1.0 } else { 0.0 };
                quads.push(Inst { rect: [x - e, y - e, x + e, y + e], p: [kind, alpha, f.rot, 0.0] });
            }
            self.draw(si, &quads)?;
        }
        Ok(())
    }

    fn draw(&mut self, si: usize, quads: &[Inst]) -> Result<()> {
        let (buf, srv) = self.gfx.instances(quads.len().max(1))?;
        let g = &self.gfx;
        let s = &self.screens[si];
        let (w, h) = ((s.rect.right - s.rect.left) as f32, (s.rect.bottom - s.rect.top) as f32);
        unsafe {
            if !quads.is_empty() {
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                g.ctx.Map(&buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
                std::ptr::copy_nonoverlapping(quads.as_ptr(), m.pData as *mut Inst, quads.len());
                g.ctx.Unmap(&buf, 0);
            }
            let cb = [w, h, 0.0, 0.0];
            g.ctx.UpdateSubresource(&g.cb, 0, None, cb.as_ptr() as _, 0, 0);
            g.ctx.OMSetRenderTargets(Some(&[Some(s.rtv.clone())]), None::<&ID3D11DepthStencilView>);
            g.ctx.ClearRenderTargetView(&s.rtv, &[0.0; 4]);
            if !quads.is_empty() {
                g.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w, Height: h, MinDepth: 0.0, MaxDepth: 1.0 }]));
                g.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                g.ctx.IASetInputLayout(None::<&ID3D11InputLayout>);
                g.ctx.VSSetShader(&g.vs, None);
                g.ctx.VSSetShaderResources(0, Some(&[Some(srv)]));
                g.ctx.VSSetConstantBuffers(0, Some(&[Some(g.cb.clone())]));
                g.ctx.PSSetShader(&g.ps, None);
                g.ctx.OMSetBlendState(&g.blend, None, 0xffff_ffff);
                g.ctx.DrawInstanced(4, quads.len() as u32, 0, 0);
            }
            s.chain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

/// GetWindowRect's idea of a window whose visible bounds were `visible`
/// (the invisible resize border sits around the visible frame).
fn window_rect_raw(visible: &RECT, hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    let mut v = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut r).is_err()
            || DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut v as *mut _ as _, std::mem::size_of::<RECT>() as u32).is_err()
        {
            return *visible;
        }
    }
    // the border's size doesn't change as the window moves
    RECT {
        left: visible.left - (v.left - r.left),
        top: visible.top - (v.top - r.top),
        right: visible.right + (r.right - v.right),
        bottom: visible.bottom + (r.bottom - v.bottom),
    }
}

/// The desktop: the window that holds the icons (Progman, or the WorkerW
/// that took them over), which is the one right above the wallpaper.
fn desktop_window() -> Option<HWND> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Option<HWND>) };
        if unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }.is_ok() {
            *out = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found: Option<HWND> = None;
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize));
    }
    found.or_else(|| unsafe { FindWindowW(w!("Progman"), PCWSTR::null()).ok() })
}

/// Snow's diagnostic log: a line per change, when ISLO_SNOW_LOG names a file
/// (dev builds only; nothing is written otherwise).
fn log(line: &str) {
    if !cfg!(debug_assertions) {
        return;
    }
    if let Some(path) = std::env::var_os("ISLO_SNOW_LOG") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{:?} {line}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs());
        }
    }
}

fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}


fn monitor_rect(m: HMONITOR) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(m, &mut mi);
    }
    mi.rcMonitor
}

fn monitor_scale(m: HMONITOR) -> f32 {
    let (mut x, mut y) = (96u32, 96u32);
    unsafe {
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x as f32 / 96.0
}

/// Every monitor's rectangle and DPI (compared each scan to notice changes).
fn monitor_list() -> Vec<(RECT, u32)> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let v = unsafe { &mut *(data.0 as *mut Vec<(RECT, u32)>) };
        v.push((monitor_rect(m), (monitor_scale(m) * 96.0).round() as u32));
        BOOL(1)
    }
    let mut v: Vec<(RECT, u32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

// ---------------- what's on screen ----------------

#[derive(PartialEq)]
enum WinKind {
    Taskbar,
    Normal,
    Other,
}

struct Win {
    hwnd: isize,
    rect: RECT,
    kind: WinKind,
    occludes: bool,
}

/// How much of a flake at (x, y) shows near the window kept clear (`r`):
/// none over it, fading in over `fade` px outside it, all of it from there.
fn clear_fade(r: &RECT, fade: f32, x: f32, y: f32) -> f32 {
    let dx = (r.left as f32 - x).max(x - r.right as f32).max(0.0);
    let dy = (r.top as f32 - y).max(y - r.bottom as f32).max(0.0);
    ((dx * dx + dy * dy).sqrt() / fade.max(1.0)).min(1.0)
}

/// The window you're using, if the snow should keep off it: its visible
/// bounds. Not the desktop or the taskbar, not one of Islo's own, and not a
/// maximized one unless `max_clear`.
fn focused_window(max_clear: bool) -> Option<RECT> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return None;
        }
        if IsZoomed(hwnd).as_bool() && !max_clear {
            return None;
        }
        describe(hwnd).filter(|w| w.kind == WinKind::Normal).map(|w| w.rect)
    }
}

/// The visible top-level windows, front to back, with their visible bounds.
fn top_windows() -> Vec<Win> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        let v = unsafe { &mut *(data.0 as *mut Vec<Win>) };
        if let Some(w) = unsafe { describe(hwnd) } {
            v.push(w);
        }
        BOOL(1)
    }
    let mut v: Vec<Win> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

unsafe fn describe(hwnd: HWND) -> Option<Win> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        if cloaked != 0 {
            return None;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut rect as *mut _ as _, std::mem::size_of::<RECT>() as u32).is_err() {
            GetWindowRect(hwnd, &mut rect).ok()?;
        }
        if rect.right - rect.left <= 0 || rect.bottom - rect.top <= 0 {
            return None;
        }
        // Click-through overlays (ours, a game's FPS counter) hide nothing, and
        // neither do the see-through layered ones that never take focus
        // (NVIDIA's and Discord's sit invisibly over the whole screen).
        let layered = ex.contains(WS_EX_LAYERED);
        let see_through = ex.contains(WS_EX_TRANSPARENT)
            || (layered && ex.contains(WS_EX_NOACTIVATE))
            || (layered && ex.contains(WS_EX_TOOLWINDOW) && class != "Shell_TrayWnd" && class != "Shell_SecondaryTrayWnd");
        let kind = match class.as_str() {
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" => WinKind::Taskbar,
            "Progman" | "WorkerW" | "IsloSnow" => return None,
            _ if see_through || ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE) => WinKind::Other,
            _ if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD.0 != 0 => WinKind::Other,
            _ => WinKind::Normal,
        };
        Some(Win { hwnd: hwnd.0 as isize, rect, kind, occludes: !see_through })
    }
}

/// A desktop icon: where its picture is (screen px), and its top edge: for
/// each pixel column from the left, how far down the first solid pixel is
/// (None where the column is see-through all the way down).
#[derive(Clone)]
struct Icon {
    rect: RECT,
    edge: Vec<Option<f32>>,
}

/// Where the desktop icons are, asked of Explorer's desktop view, with the
/// shape of each one's picture (read once into `shapes`). None if Explorer
/// isn't answering.
fn desktop_icons(shapes: &mut HashMap<(String, i32), (Instant, Vec<Option<f32>>)>) -> Option<Vec<Icon>> {
    unsafe {
        let sw: IShellWindows = CoCreateInstance(&ShellWindows, None::<&windows::core::IUnknown>, CLSCTX_ALL).ok()?;
        let loc = VARIANT::from(CSIDL_DESKTOP as i32);
        let root = VARIANT::default();
        let mut hwnd = 0i32;
        let disp = sw.FindWindowSW(&loc, &root, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH).ok()?;
        let sp: IServiceProvider = disp.cast().ok()?;
        let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser).ok()?;
        let view = browser.QueryActiveShellView().ok()?;
        let def = view.GetWindow().ok()?;
        let list = FindWindowExW(Some(def), None, w!("SysListView32"), PCWSTR::null()).ok()?;
        if !IsWindowVisible(list).as_bool() {
            return Some(Vec::new()); // desktop icons are turned off
        }
        let fv: IFolderView = view.cast().ok()?;
        let fv2: IFolderView2 = view.cast().ok()?;
        let mut mode = FOLDERVIEWMODE(0);
        let mut size = 48i32;
        let _ = fv2.GetViewModeAndIconSize(&mut mode, &mut size);
        let mut spacing = POINT::default();
        let _ = fv.GetSpacing(&mut spacing);
        let mut origin = POINT::default();
        let _ = ClientToScreen(list, &mut origin);
        let scale = monitor_scale(MonitorFromWindow(list, MONITOR_DEFAULTTOPRIMARY));
        let icon = ((size as f32 * scale).round() as i32).min(spacing.x.max(1));
        let n = fv.ItemCount(SVGIO_ALLVIEW).ok()?.min(500);
        // the desktop's items, in our own process, to draw their pictures
        let desk = SHGetDesktopFolder().ok();
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let Ok(pidl) = fv.Item(i) else { continue };
            let pos = fv.GetItemPosition(pidl);
            let edge = desk.as_ref().and_then(|d| icon_edge(d, pidl, icon, shapes));
            CoTaskMemFree(Some(pidl as _));
            let Ok(pos) = pos else { continue };
            // The position is already the picture's left, centered in its
            // cell; the picture itself starts a little below its top.
            let left = origin.x + pos.x;
            let top = origin.y + pos.y + (5.0 * scale).round() as i32;
            // no picture to go by: its whole width, as before
            let edge = edge.unwrap_or_else(|| {
                let inset = (icon as f32 * 0.14) as usize;
                (0..icon as usize).map(|x| (x >= inset && x + inset < icon as usize).then_some(0.0)).collect()
            });
            out.push(Icon { rect: RECT { left, top, right: left + icon, bottom: top + icon }, edge });
        }
        Some(out)
    }
}

/// The top edge of one desktop item's picture at `size` px (see `Icon`):
/// Windows draws the icon for us (as the desktop does) and we look for the
/// first solid pixel down each column.
unsafe fn icon_edge(desk: &IShellFolder, pidl: *const windows::Win32::UI::Shell::Common::ITEMIDLIST, size: i32, shapes: &mut HashMap<(String, i32), (Instant, Vec<Option<f32>>)>) -> Option<Vec<Option<f32>>> {
    unsafe {
        let item: IShellItem = SHCreateItemWithParent(None, desk, pidl).ok()?;
        let name = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok().map(|p| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            s
        })?;
        let key = (name, size);
        if let Some((at, edge)) = shapes.get(&key) {
            if at.elapsed() < Duration::from_secs(60) {
                return Some(edge.clone());
            }
        }
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let bmp = factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY).ok()?;
        let edge = bitmap_edge(bmp);
        let _ = DeleteObject(bmp.into());
        let edge = edge?;
        let solid: Vec<f32> = edge.iter().flatten().copied().collect();
        log(&format!(
            "icon {} at {size} px: {} of {} columns solid, top {:.0}..{:.0} px down",
            key.0,
            solid.len(),
            edge.len(),
            solid.iter().copied().fold(f32::MAX, f32::min),
            solid.iter().copied().fold(0.0, f32::max)
        ));
        shapes.insert(key, (Instant::now(), edge.clone()));
        Some(edge)
    }
}

/// The first solid pixel down each column of a 32-bit picture (by its alpha).
unsafe fn bitmap_edge(bmp: HBITMAP) -> Option<Vec<Option<f32>>> {
    unsafe {
        let mut info = BITMAP::default();
        if GetObjectW(bmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as _)) == 0 {
            return None;
        }
        let (w, h) = (info.bmWidth, info.bmHeight.abs());
        if w <= 0 || h <= 0 || w > 512 || h > 512 {
            return None;
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top row first
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let got = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bmi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if got == 0 {
            return None;
        }
        let at = |x: i32, y: i32| &px[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize];
        // a picture without an alpha channel: solid wherever it isn't black
        let has_alpha = px.chunks(4).any(|p| p[3] != 0);
        let solid = |p: &[u8]| if has_alpha { p[3] >= 110 } else { p[0] | p[1] | p[2] != 0 };
        Some((0..w).map(|x| (0..h).find(|&y| solid(at(x, y))).map(|y| y as f32)).collect())
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flakes_fade_out_over_the_window_in_use() {
        let r = RECT { left: 100, top: 100, right: 300, bottom: 200 };
        // over it, and on its edge: gone
        assert_eq!(clear_fade(&r, 8.0, 150.0, 150.0), 0.0);
        assert_eq!(clear_fade(&r, 8.0, 100.0, 120.0), 0.0);
        // half the fade away: half there
        assert_eq!(clear_fade(&r, 8.0, 96.0, 150.0), 0.5);
        assert_eq!(clear_fade(&r, 8.0, 150.0, 204.0), 0.5);
        // past the fade, or far off: all there
        assert_eq!(clear_fade(&r, 8.0, 308.0, 150.0), 1.0);
        assert_eq!(clear_fade(&r, 8.0, 20.0, 20.0), 1.0);
    }
}
